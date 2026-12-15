// SPDX-License-Identifier: GPL-2.0-or-later
/*
 * snd_galaxy: Antelope Galaxy 32 (Thunderbolt, PCI 1d4b:a2d0) driver.
 *
 *  - long-lived control link (two DMA message rings + mailbox), drained by a
 *    kernel thread that routes replies to waiting requesters and queues
 *    code-10 (Manager Server) messages for userspace;
 *  - /dev/galaxyN: a misc character device carrying raw code-10 messages
 *    (16-byte "PCIe" header + payload) to and from the Manager Server;
 *  - ALSA card "Galaxy32": one PCM device, playback + capture, S32_LE
 *    interleaved, channel counts from message 4, rates from message 5.
 *
 * Every hardware step cites notes/2026-12-14_kext-static-analysis.md as
 * "§n". Where the notes say the macOS kext does X, this driver does X in the
 * same order. The control-link code paths are the ones galaxy_probe.c proved
 * on the device (2026-12-14); the audio path is unverified.
 *
 * Update-mode devices (1d4b:b2d0) are deliberately never matched.
 */
#include <linux/module.h>
#include <linux/pci.h>
#include <linux/dma-mapping.h>
#include <linux/delay.h>
#include <linux/jiffies.h>
#include <linux/kthread.h>
#include <linux/sched.h>
#include <linux/wait.h>
#include <linux/slab.h>
#include <linux/kref.h>
#include <linux/idr.h>
#include <linux/miscdevice.h>
#include <linux/fs.h>
#include <linux/poll.h>
#include <linux/uaccess.h>
#include <linux/interrupt.h>
#include <linux/workqueue.h>
#include <sound/core.h>
#include <sound/pcm.h>
#include <sound/memalloc.h>

#define GX_VID		0x1d4b
#define GX_DID		0xa2d0	/* normal mode; 0xb2d0 (update mode) is never touched */

/* BAR0 registers (§1, §3.4, §5.1, §6.2) */
#define GX_SYS		0x0000	/* write-only, shadowed (§1) */
#define GX_SYS_AUDIO	0x0003	/* audio DMA channels, both directions (§4.1.7, §7 q2) */
#define GX_SYS_CTRL	0x000c	/* control-ring DMA channels (§6.3) */
#define GX_SYS_STREAM	0x0100	/* set after message 8 succeeds (§4.1.8) */
#define GX_SYS_MSGIRQ	0x0200	/* control-message interrupt enable/re-arm (§5.2, §5.4) */
#define GX_CH_PB_PAGE	0x4000
#define GX_CH_PB_CFG	0x4004	/* read side: bits 27:16 = current block (§3.4) */
#define GX_CH_CAP_PAGE	0x4008
#define GX_CH_CAP_CFG	0x400c
#define GX_CH_CTRL_TX_PAGE	0x4010
#define GX_CH_CTRL_TX_CFG	0x4014
#define GX_CH_CTRL_RX_PAGE	0x4018
#define GX_CH_CTRL_RX_CFG	0x401c
#define GX_ATT		0x6000	/* 512 page-frame entries (§3.1) */
#define GX_ATT_ENTRIES	512
#define GX_IRQ_STATUS	0x6008	/* read side, assumed read-to-clear (§5.1, §7 q5) */
#define GX_MBOX_CTRL	0x8000	/* w: 1 start, 2 stop, 0 idle; r: bit0 running */
#define GX_MBOX_INFO	0x8004
#define GX_MBOX_TX	0x8008	/* w: our write index; r: device read index */
#define GX_MBOX_RX	0x800c	/* w: our read index; r: device write index */

/* Control messages (§6.1, §6.2) */
#define GX_MAGIC	0x65494350	/* "PCIe" */
#define GX_BLK		128
#define GX_NBLK		128
#define GX_RING		(GX_BLK * GX_NBLK)	/* 16 KiB = 4 ATT pages */
#define GX_HDR		16
#define GX_MAX_MSG	0x500
#define GX_REPLY	0x80000000u

#define GX_MSG_INFO	3
#define GX_MSG_CHANNELS	4
#define GX_MSG_RATES	5
#define GX_MSG_GET_RATE	6
#define GX_MSG_SET_RATE	7
#define GX_MSG_STREAM_ON	8
#define GX_MSG_STREAM_OFF	9
#define GX_MSG_CPANEL	10

#define GX_INFO_TIMEOUT_MS	5000	/* messages 3-6 (§6.5) */
#define GX_STREAM_TIMEOUT_MS	1500	/* messages 7-9, with retry on status 3 (§6.5) */
#define GX_STATUS_BUSY	3

/* Audio DMA (§3.1, §3.3) */
#define GX_ATT_CAP_FIRST	0x008
#define GX_ATT_PB_FIRST		0x104
#define GX_AUDIO_PAGES		0xfc	/* 252 pages per direction */
#define GX_AUDIO_BYTES		(GX_AUDIO_PAGES * 4096)
#define GX_TARGET_FRAMES	0x1555	/* kext's target ring length (§3.3) */
#define GX_FIELD_MAX		0x1000	/* 12-bit block / word fields (§3.4) */
#define GX_CFG_PB		0xA0000000u
#define GX_CFG_CAP		0xF0000000u

#define GX_QUEUE_LEN	64	/* like the kext's 64-node queue (§6.4) */

static bool msi;
module_param(msi, bool, 0444);
MODULE_PARM_DESC(msi, "Use the MSI vector for control-message wake-ups (default off: poll only)");

static unsigned int poll_ms = 4;
module_param(poll_ms, uint, 0644);
MODULE_PARM_DESC(poll_ms, "Control-ring poll interval in ms (default 4)");

static bool fixed_buffer = true;
module_param(fixed_buffer, bool, 0444);
MODULE_PARM_DESC(fixed_buffer, "Force the kext's ring length (4032 frames at 64 ch) as the ALSA buffer (default on)");

static unsigned int max_rate = 192000;
module_param(max_rate, uint, 0444);
MODULE_PARM_DESC(max_rate, "Highest sample rate offered to ALSA (default 192000)");

static DEFINE_IDA(gx_ida);

/* One message received from the device, queued for /dev/galaxyN. */
struct gx_qmsg {
	u32 len;
	u8 data[];
};

struct gx_dir {
	struct snd_pcm_substream *ss;	/* set while open */
	struct snd_dma_buffer buf;	/* fixed 252 pages, ATT-mapped at probe */
	bool buf_ok;
	unsigned int channels;
	bool configured;		/* hw_params done */
	unsigned int rate, frames;	/* from hw_params */
	bool running;			/* live: the period thread advances it */
	bool start_pending;		/* triggered, waiting for the period thread */
	unsigned int last_pos;		/* frames, for period accounting */
	unsigned int accum;
};

struct galaxy {
	struct kref ref;
	struct pci_dev *pdev;
	void __iomem *bar;
	bool gone;			/* surprise removal detected */

	spinlock_t sys_lock;
	u32 sys;			/* shadow of the write-only system register (§1) */

	/* control rings */
	u8 *rx, *tx;
	dma_addr_t rxd, txd;
	unsigned int rx_rd, tx_wr;
	bool link_up;
	struct mutex tx_lock;		/* host->device ring + link_up */
	struct task_struct *rx_task;
	wait_queue_head_t rx_wq;
	bool rx_kick;
	u8 *rxbuf;			/* GX_RING bytes, rx thread only */
	unsigned int rx_fail;

	/* one outstanding request at a time (§6.4 sendWaitMessage) */
	struct mutex req_lock;
	spinlock_t req_slock;
	wait_queue_head_t req_wq;
	u32 req_code;			/* reply code we wait for, 0 = none */
	bool req_done;
	u32 req_len;
	u8 req_reply[GX_MAX_MSG];

	/* code-10 queue for userspace (§6.4 queue 1) */
	spinlock_t q_lock;
	wait_queue_head_t q_wq;
	struct gx_qmsg *q[GX_QUEUE_LEN];
	unsigned int q_head, q_count;
	unsigned long q_dropped;
	bool q_dead;
	atomic_t misc_open;
	struct miscdevice misc;
	bool misc_ok;
	int id;
	char misc_name[24];

	/* interrupts (optional, §5) */
	int irq;
	atomic_t audio_irqs;

	/* device data (§6.5) */
	char name[21], serial[17], ver[3][9];
	unsigned int out_ch, in_ch;
	unsigned int rates[8];
	struct snd_pcm_hw_constraint_list rate_list;
	u32 dev_rate;
	bool msi;			/* MSI in use for this device */

	/* audio */
	struct snd_card *card;
	struct snd_pcm *pcm;
	struct mutex hw_lock;		/* shared hardware stream */
	bool hw_running, hw_dead;
	/*
	 * Trigger never touches the hardware (it runs on the audio server's
	 * realtime thread and must not sleep there): it records a request and
	 * the period thread does the slow part (firmware round trips, waiting
	 * for the ring wrap). Protected by st_lock; wrap_* by hw_lock.
	 */
	bool stop_pending;
	bool wrap_wait;
	unsigned int wrap_prev;
	unsigned long wrap_end;
	unsigned int hw_rate, hw_frames, hw_fpb;
	spinlock_t st_lock;		/* gx_dir.running/ss/last_pos/accum */
	struct gx_dir dir[2];		/* indexed by SNDRV_PCM_STREAM_* */
	struct task_struct *pcm_task;
	wait_queue_head_t pcm_wq;
	struct mutex pcm_iter_lock;	/* one period-thread iteration */
	bool pos_seen;
	unsigned long start_jiffies;
};

/* ------------------------------------------------------------------ */
/* Register access (§1)                                                */

static u32 gx_rd(struct galaxy *g, u32 off)
{
	u32 v;

	if (g->gone)
		return ~0u;
	v = ioread32(g->bar + off);
	/* §1 read32: all-ones means the device may be unplugged */
	if (unlikely(v == ~0u) && !pci_device_is_present(g->pdev)) {
		g->gone = true;
		dev_warn(&g->pdev->dev, "device gone (surprise removal)\n");
		wake_up_all(&g->req_wq);
		wake_up_all(&g->rx_wq);
		wake_up_all(&g->q_wq);
	}
	return v;
}

static void gx_wr(struct galaxy *g, u32 off, u32 v)
{
	if (!g->gone)	/* §1 write32: nothing once unplugged */
		iowrite32(v, g->bar + off);
}

/* §1 systemBitsSet / systemBitsClear: shadowed, never read back */
static void gx_sys(struct galaxy *g, u32 set, u32 clear)
{
	unsigned long flags;

	spin_lock_irqsave(&g->sys_lock, flags);
	g->sys = (g->sys | set) & ~clear;
	gx_wr(g, GX_SYS, g->sys);
	spin_unlock_irqrestore(&g->sys_lock, flags);
}

static void gx_sys_write(struct galaxy *g, u32 v)
{
	unsigned long flags;

	spin_lock_irqsave(&g->sys_lock, flags);
	g->sys = v;
	gx_wr(g, GX_SYS, v);
	spin_unlock_irqrestore(&g->sys_lock, flags);
}

static void gx_att_clear(struct galaxy *g, unsigned int first, unsigned int n)
{
	unsigned int i;

	for (i = first; i < first + n && i < GX_ATT_ENTRIES; i++)
		gx_wr(g, GX_ATT + 4 * i, 0);
}

/* ------------------------------------------------------------------ */
/* Control rings (§6.2, §6.3) — same code paths as galaxy_probe.c      */

static u32 gx_erase_word(unsigned int i)
{
	return 0xFEEDF00Du + (u32)i * 0x1B74D9B1u;
}

/* §6.2 eraseBlocks: receive blocks are pre-filled so a landed DMA write shows */
static void gx_erase(u8 *blk)
{
	u32 *w = (u32 *)blk;
	unsigned int i;

	for (i = 0; i < GX_BLK / 4; i++)
		WRITE_ONCE(w[i], gx_erase_word(i));
}

static bool gx_erased(const u8 *blk)
{
	const u32 *w = (const u32 *)blk;
	unsigned int i;

	for (i = 0; i < GX_BLK / 4; i++)
		if (READ_ONCE(w[i]) != gx_erase_word(i))
			return false;
	return true;
}

/* §6.2 waitForValidBlock: up to 25 tries at 2 ms */
static bool gx_wait_block(struct galaxy *g, unsigned int blk)
{
	int t;

	for (t = 0; t < 25; t++) {
		dma_rmb();
		if (!gx_erased(g->rx + (blk & (GX_NBLK - 1)) * GX_BLK))
			return true;
		if (g->gone || kthread_should_stop())
			return false;
		usleep_range(2000, 2500);
	}
	return false;
}

/* §6.3 stopControlProtocol: acts only if the firmware says it is running */
static void gx_stop_protocol(struct galaxy *g)
{
	unsigned long end;

	if (!g->gone && (gx_rd(g, GX_MBOX_CTRL) & 1)) {
		gx_wr(g, GX_MBOX_CTRL, 2);
		gx_sys(g, 0, GX_SYS_MSGIRQ);	/* §5.4 notifications off */
		end = jiffies + msecs_to_jiffies(2000);
		while (!g->gone && (gx_rd(g, GX_MBOX_CTRL) & 1) && time_before(jiffies, end))
			usleep_range(1000, 2000);
		gx_wr(g, GX_MBOX_CTRL, 0);
	}
	gx_wr(g, GX_CH_CTRL_TX_PAGE, 0);
	gx_wr(g, GX_CH_CTRL_TX_CFG, 0);
	gx_wr(g, GX_CH_CTRL_RX_PAGE, 0);
	gx_wr(g, GX_CH_CTRL_RX_CFG, 0);
	gx_sys(g, 0, GX_SYS_CTRL | GX_SYS_MSGIRQ);
}

/* §6.3 start() + startControlProtocol() */
static int gx_start_protocol(struct galaxy *g)
{
	unsigned long end;
	int i;

	gx_stop_protocol(g);

	/* §3.1: ATT pages 0-3 = device->host ring, 4-7 = host->device ring */
	for (i = 0; i < 4; i++) {
		gx_wr(g, GX_ATT + 4 * i, (u32)((g->rxd + i * 4096) >> 12));
		gx_wr(g, GX_ATT + 4 * (4 + i), (u32)((g->txd + i * 4096) >> 12));
	}

	gx_wr(g, GX_CH_CTRL_TX_PAGE, 4);
	gx_wr(g, GX_CH_CTRL_TX_CFG, 0xA007F01F);
	gx_wr(g, GX_CH_CTRL_RX_PAGE, 0);
	gx_wr(g, GX_CH_CTRL_RX_CFG, 0xE007F01F);
	gx_sys(g, GX_SYS_CTRL, 0);

	/* §6.2 reset(): erase every receive block, both indices to 0 */
	for (i = 0; i < GX_NBLK; i++)
		gx_erase(g->rx + i * GX_BLK);
	memset(g->tx, 0, GX_RING);
	wmb();
	g->rx_rd = 0;
	g->tx_wr = 0;
	gx_wr(g, GX_MBOX_RX, 0);
	gx_wr(g, GX_MBOX_TX, 0);

	dev_info(&g->pdev->dev, "mailbox before start: ctrl %08x info %08x tx %08x rx %08x\n",
		 gx_rd(g, GX_MBOX_CTRL), gx_rd(g, GX_MBOX_INFO),
		 gx_rd(g, GX_MBOX_TX), gx_rd(g, GX_MBOX_RX));

	gx_wr(g, GX_MBOX_CTRL, 1);
	end = jiffies + msecs_to_jiffies(2000);
	while (!(gx_rd(g, GX_MBOX_CTRL) & 1)) {
		if (g->gone || time_after(jiffies, end)) {
			dev_err(&g->pdev->dev, "control protocol: no ack in 2 s (ctrl %08x)\n",
				gx_rd(g, GX_MBOX_CTRL));
			return -ETIMEDOUT;
		}
		usleep_range(1000, 2000);
	}
	dev_info(&g->pdev->dev, "control protocol running\n");
	return 0;
}

/*
 * §6.2 write: copy a whole message (header included) into the host->device
 * ring and advance 0x8008. Caller holds tx_lock.
 */
static int gx_send_raw_locked(struct galaxy *g, const u8 *msg, u32 total)
{
	unsigned int nblk = DIV_ROUND_UP(total, GX_BLK), used, i, pos;

	if (!g->link_up || g->gone)
		return -ENODEV;
	if (total < GX_HDR || total > GX_MAX_MSG)
		return -EINVAL;
	used = (g->tx_wr - (gx_rd(g, GX_MBOX_TX) & (GX_NBLK - 1))) & (GX_NBLK - 1);
	if (g->gone)
		return -ENODEV;
	if (used + nblk >= GX_NBLK)
		return -EBUSY;
	pos = g->tx_wr * GX_BLK;
	for (i = 0; i < total; i++)
		g->tx[(pos + i) % GX_RING] = msg[i];
	wmb();
	g->tx_wr = (g->tx_wr + nblk) & (GX_NBLK - 1);
	gx_wr(g, GX_MBOX_TX, g->tx_wr);
	return 0;
}

/* Send, retrying a full ring for up to @timeout_ms (0 = no retry). */
static int gx_send_raw(struct galaxy *g, const u8 *msg, u32 total, unsigned int timeout_ms)
{
	unsigned long end = jiffies + msecs_to_jiffies(timeout_ms);
	int ret;

	for (;;) {
		mutex_lock(&g->tx_lock);
		ret = gx_send_raw_locked(g, msg, total);
		mutex_unlock(&g->tx_lock);
		if (ret != -EBUSY || !timeout_ms || time_after(jiffies, end))
			return ret;
		usleep_range(2000, 3000);
	}
}

static int gx_send(struct galaxy *g, u32 code, const void *data, u32 len)
{
	u8 msg[GX_HDR + 16];
	u32 hdr[4] = { GX_MAGIC, GX_HDR + len, code, 0 };

	if (len > sizeof(msg) - GX_HDR)
		return -EINVAL;
	memcpy(msg, hdr, GX_HDR);
	if (len)
		memcpy(msg + GX_HDR, data, len);
	return gx_send_raw(g, msg, GX_HDR + len, 200);
}

/* §6.4: code 10 goes to the userspace queue; drop the oldest when full. */
static void gx_queue_cpanel(struct galaxy *g, const u8 *msg, u32 len)
{
	struct gx_qmsg *m, *old = NULL;
	unsigned long dropped = 0;

	m = kmalloc(sizeof(*m) + len, GFP_KERNEL);
	if (!m) {
		spin_lock(&g->q_lock);
		dropped = ++g->q_dropped;
		spin_unlock(&g->q_lock);
		dev_warn_ratelimited(&g->pdev->dev, "code-10 message dropped (no memory), %lu total\n",
				     dropped);
		return;
	}
	m->len = len;
	memcpy(m->data, msg, len);

	spin_lock(&g->q_lock);
	if (g->q_count == GX_QUEUE_LEN) {
		old = g->q[g->q_head];
		g->q_head = (g->q_head + 1) % GX_QUEUE_LEN;
		g->q_count--;
		dropped = ++g->q_dropped;
	}
	g->q[(g->q_head + g->q_count) % GX_QUEUE_LEN] = m;
	g->q_count++;
	spin_unlock(&g->q_lock);
	kfree(old);
	if (old) {
		/*
		 * Normal while nothing reads /dev/galaxyN: the device sends its
		 * state report ~30x/s. One line per 10 s with the running count.
		 */
		static DEFINE_RATELIMIT_STATE(rs, 10 * HZ, 1);

		if (__ratelimit(&rs))
			dev_info(&g->pdev->dev,
				 "code-10 queue full (nobody reading /dev/galaxy), %lu dropped so far\n",
				 dropped);
	}
	wake_up_interruptible(&g->q_wq);
}

static void gx_route(struct galaxy *g, const u8 *msg, u32 len)
{
	u32 code, rate_hi;
	bool taken = false;

	memcpy(&code, msg + 8, 4);

	if ((code & ~GX_REPLY) == GX_MSG_CPANEL) {	/* §6.4: (code & 0x7fffffff) == 10 */
		gx_queue_cpanel(g, msg, len);
		return;
	}

	spin_lock(&g->req_slock);
	if (g->req_code && code == g->req_code && !g->req_done) {
		memcpy(g->req_reply, msg, len);
		g->req_len = len;
		g->req_done = true;
		taken = true;
	}
	spin_unlock(&g->req_slock);
	if (taken) {
		wake_up(&g->req_wq);
		return;
	}

	/* §4.3: unsolicited message 7 = device-initiated rate change */
	if (code == GX_MSG_SET_RATE && len >= GX_HDR + 8) {
		memcpy(&rate_hi, msg + GX_HDR + 4, 4);	/* integer Hz of the 32.32 value */
		dev_info(&g->pdev->dev, "device changed sample rate to %u Hz\n", rate_hi);
		WRITE_ONCE(g->dev_rate, rate_hi);	/* the period thread acts on it */
		return;
	}

	dev_info_ratelimited(&g->pdev->dev, "unhandled message code 0x%08x, %u bytes\n", code, len);
	print_hex_dump_debug("galaxy unhandled: ", DUMP_PREFIX_OFFSET, 16, 1, msg,
			     min_t(u32, len, 64), false);
}

/* Give up on the ring contents: skip to the device's write index. */
static void gx_rx_resync(struct galaxy *g)
{
	unsigned int wr = gx_rd(g, GX_MBOX_RX) & (GX_NBLK - 1);

	if (g->gone)
		return;
	dev_warn(&g->pdev->dev, "rx ring resync: skipping blocks %u..%u\n", g->rx_rd, wr);
	while (g->rx_rd != wr) {
		gx_erase(g->rx + g->rx_rd * GX_BLK);
		g->rx_rd = (g->rx_rd + 1) & (GX_NBLK - 1);
	}
	wmb();
	gx_wr(g, GX_MBOX_RX, g->rx_rd);
	g->rx_fail = 0;
}

/*
 * §6.2 checkRead/read: one message from the device->host ring.
 * Returns 1 if a message was consumed, 0 if the ring is empty, <0 on error
 * (the read index is not advanced; the caller retries later).
 */
static int gx_recv_one(struct galaxy *g)
{
	unsigned int wr, nblk, used, i, pos;
	u32 hdr[4];

	wr = gx_rd(g, GX_MBOX_RX) & (GX_NBLK - 1);
	if (g->gone)
		return -ENODEV;
	if (wr == g->rx_rd)
		return 0;
	used = (wr - g->rx_rd) & (GX_NBLK - 1);

	if (!gx_wait_block(g, g->rx_rd))
		return -EIO;
	dma_rmb();
	memcpy(hdr, g->rx + g->rx_rd * GX_BLK, GX_HDR);
	if (hdr[0] != GX_MAGIC || hdr[1] < GX_HDR ||
	    DIV_ROUND_UP(hdr[1], GX_BLK) > used) {
		/* §6.2: on a bad header the kext retries once after 5 ms */
		usleep_range(5000, 6000);
		dma_rmb();
		memcpy(hdr, g->rx + g->rx_rd * GX_BLK, GX_HDR);
		if (hdr[0] != GX_MAGIC || hdr[1] < GX_HDR ||
		    DIV_ROUND_UP(hdr[1], GX_BLK) > used) {
			dev_warn(&g->pdev->dev, "bad header %08x %08x %08x %08x\n",
				 hdr[0], hdr[1], hdr[2], hdr[3]);
			return -EPROTO;
		}
	}
	nblk = DIV_ROUND_UP(hdr[1], GX_BLK);
	if (!gx_wait_block(g, g->rx_rd + nblk - 1))
		return -EIO;
	dma_rmb();
	pos = g->rx_rd * GX_BLK;
	for (i = 0; i < hdr[1]; i++)
		g->rxbuf[i] = g->rx[(pos + i) % GX_RING];
	/* §6.2: re-erase the consumed blocks, then hand them back */
	for (i = 0; i < nblk; i++)
		gx_erase(g->rx + ((g->rx_rd + i) & (GX_NBLK - 1)) * GX_BLK);
	wmb();
	g->rx_rd = (g->rx_rd + nblk) & (GX_NBLK - 1);
	gx_wr(g, GX_MBOX_RX, g->rx_rd);

	if (hdr[1] > GX_MAX_MSG) {
		/* §6.1: queues cap messages at 0x500; consume and drop */
		dev_warn_ratelimited(&g->pdev->dev, "dropping oversized message code 0x%08x, %u bytes\n",
				     hdr[2], hdr[1]);
		return 1;
	}
	gx_route(g, g->rxbuf, hdr[1]);
	return 1;
}

static void gx_drain(struct galaxy *g)
{
	int n, ret;

	for (n = 0; n < 64 && !kthread_should_stop(); n++) {
		ret = gx_recv_one(g);
		if (ret > 0) {
			g->rx_fail = 0;
			continue;
		}
		if (ret == -EPROTO) {
			gx_rx_resync(g);
		} else if (ret == -EIO && ++g->rx_fail >= 20) {
			dev_warn(&g->pdev->dev, "rx block never landed\n");
			gx_rx_resync(g);
		}
		return;
	}
}

/*
 * The kext drains the ring from the message interrupt (§5.2) and from a
 * 150 ms fallback timer (§5.3). Here a thread polls every poll_ms, and the
 * optional MSI just wakes it early.
 */
static int gx_rx_thread(void *arg)
{
	struct galaxy *g = arg;

	while (!kthread_should_stop()) {
		if (!g->gone) {
			gx_drain(g);
			if (g->irq) {
				gx_sys(g, GX_SYS_MSGIRQ, 0);	/* §5.2: re-arm, then drain again */
				gx_drain(g);
			}
		}
		wait_event_interruptible_timeout(g->rx_wq, READ_ONCE(g->rx_kick) ||
						 kthread_should_stop(),
						 msecs_to_jiffies(max(poll_ms, 1u)));
		WRITE_ONCE(g->rx_kick, false);
	}
	return 0;
}

/*
 * §6.4 sendWaitMessage / sendRetryMessage. Sends @code with @data, waits for
 * code|0x80000000. With @retry_busy, status 3 is resent every 50 ms until the
 * deadline. Returns the reply status (>= 0) or a negative errno; the reply
 * (header included) is copied to @reply (GX_MAX_MSG bytes) if given.
 */
static int gx_request(struct galaxy *g, u32 code, const void *data, u32 len,
		      u8 *reply, u32 *reply_len, unsigned int timeout_ms, bool retry_busy)
{
	unsigned long end = jiffies + msecs_to_jiffies(timeout_ms);
	long left;
	u32 status;
	int ret;

	mutex_lock(&g->req_lock);
	for (;;) {
		spin_lock(&g->req_slock);
		g->req_code = code | GX_REPLY;
		g->req_done = false;
		spin_unlock(&g->req_slock);

		ret = gx_send(g, code, data, len);
		if (ret)
			break;

		left = (long)end - (long)jiffies;
		if (left <= 0)
			left = 1;
		wait_event_timeout(g->req_wq, READ_ONCE(g->req_done) || g->gone, left);

		spin_lock(&g->req_slock);
		g->req_code = 0;
		spin_unlock(&g->req_slock);

		if (!g->req_done) {
			ret = g->gone ? -ENODEV : -ETIMEDOUT;
			break;
		}
		memcpy(&status, g->req_reply + 12, 4);
		if (status == GX_STATUS_BUSY && retry_busy && time_before(jiffies, end)) {
			msleep(50);
			continue;
		}
		if (reply)
			memcpy(reply, g->req_reply, g->req_len);
		if (reply_len)
			*reply_len = g->req_len;
		ret = status;
		break;
	}
	spin_lock(&g->req_slock);
	g->req_code = 0;
	spin_unlock(&g->req_slock);
	mutex_unlock(&g->req_lock);
	if (ret < 0)
		dev_warn(&g->pdev->dev, "message %u failed: %d\n", code, ret);
	return ret;
}

/* ------------------------------------------------------------------ */
/* Probe-time queries (§2.2 step 13, §6.5)                             */

static const unsigned int gx_known_rates[] = {
	32000, 44100, 48000, 88200, 96000, 176400, 192000
};
static const unsigned int gx_rate_fpb[] = { 2, 2, 2, 4, 4, 8, 8 };	/* §3.3 ratesToSizes */

static unsigned int gx_fpb(unsigned int rate)
{
	unsigned int i, best = 0, d, bd = ~0u;

	for (i = 0; i < ARRAY_SIZE(gx_known_rates); i++) {	/* nearest rate wins */
		d = abs((int)rate - (int)gx_known_rates[i]);
		if (d < bd) {
			bd = d;
			best = i;
		}
	}
	return gx_rate_fpb[best];
}

static void gx_copy_str(char *dst, const u8 *src, size_t n)
{
	size_t i;

	for (i = 0; i < n && src[i]; i++)
		dst[i] = (src[i] >= 0x20 && src[i] < 0x7f) ? src[i] : '?';
	dst[i] = 0;
}

static void gx_query(struct galaxy *g)
{
	u8 *r;
	u32 len = 0, cnt, i, j, lo, hi, part;
	u64 rate;
	int st;

	r = kmalloc(GX_MAX_MSG, GFP_KERNEL);
	if (!r)
		return;

	st = gx_request(g, GX_MSG_INFO, NULL, 0, r, &len, GX_INFO_TIMEOUT_MS, false);
	if (st >= 0 && len >= GX_HDR + 0x3c) {
		gx_copy_str(g->name, r + GX_HDR, 20);
		gx_copy_str(g->serial, r + GX_HDR + 0x14, 16);
		gx_copy_str(g->ver[0], r + GX_HDR + 0x24, 8);
		gx_copy_str(g->ver[1], r + GX_HDR + 0x2c, 8);
		gx_copy_str(g->ver[2], r + GX_HDR + 0x34, 8);
		dev_info(&g->pdev->dev, "info (3): status %d, name '%s' serial '%s' v '%s' '%s' '%s'\n",
			 st, g->name, g->serial, g->ver[0], g->ver[1], g->ver[2]);
	} else {
		dev_err(&g->pdev->dev, "info (3) failed: %d (%u bytes)\n", st, len);
	}

	len = 0;
	st = gx_request(g, GX_MSG_CHANNELS, NULL, 0, r, &len, GX_INFO_TIMEOUT_MS, false);
	if (st >= 0 && len >= GX_HDR + 0x52) {
		g->out_ch = r[GX_HDR + 0x50];
		g->in_ch = r[GX_HDR + 0x51];
		if (len >= GX_HDR + 0x56) {
			memcpy(&part, r + GX_HDR + 0x52, 4);
			dev_info(&g->pdev->dev, "channels (4): outputs %u, inputs %u, partition %u\n",
				 g->out_ch, g->in_ch, part);
		} else {
			dev_info(&g->pdev->dev, "channels (4): outputs %u, inputs %u\n",
				 g->out_ch, g->in_ch);
		}
	} else {
		dev_err(&g->pdev->dev, "channels (4) failed or short: %d (%u bytes)\n", st, len);
	}

	len = 0;
	g->rate_list.count = 0;
	st = gx_request(g, GX_MSG_RATES, NULL, 0, r, &len, GX_INFO_TIMEOUT_MS, false);
	if (st >= 0 && len >= GX_HDR + 4) {
		cnt = r[GX_HDR] | r[GX_HDR + 1] << 8;
		dev_info(&g->pdev->dev, "rates (5): %u range(s)\n", cnt);
		for (i = 0; i < cnt && GX_HDR + 4 + i * 8 + 8 <= len; i++) {
			memcpy(&lo, r + GX_HDR + 4 + i * 8, 4);
			memcpy(&hi, r + GX_HDR + 8 + i * 8, 4);
			dev_info(&g->pdev->dev, "  %u - %u Hz\n", lo, hi);
			/* §4.3: ranges only count within 8000-512000 Hz */
			if (lo < 8000 || hi > 512000 || lo > hi)
				continue;
			for (j = 0; j < ARRAY_SIZE(gx_known_rates); j++) {
				unsigned int k, rt = gx_known_rates[j];
				bool dup = false;

				if (rt < lo || rt > hi || rt > max_rate)
					continue;
				for (k = 0; k < g->rate_list.count; k++)
					dup |= g->rates[k] == rt;
				if (!dup && g->rate_list.count < ARRAY_SIZE(g->rates))
					g->rates[g->rate_list.count++] = rt;
			}
		}
	} else {
		dev_err(&g->pdev->dev, "rates (5) failed: %d\n", st);
	}
	if (!g->rate_list.count) {
		dev_warn(&g->pdev->dev, "no usable rates from message 5, offering 44.1/48 kHz\n");
		g->rates[0] = 44100;
		g->rates[1] = 48000;
		g->rate_list.count = 2;
	}
	/* sort ascending (they come out of the table in order per range) */
	for (i = 1; i < g->rate_list.count; i++)
		for (j = i; j > 0 && g->rates[j - 1] > g->rates[j]; j--)
			swap(g->rates[j - 1], g->rates[j]);
	g->rate_list.list = g->rates;

	len = 0;
	st = gx_request(g, GX_MSG_GET_RATE, NULL, 0, r, &len, GX_INFO_TIMEOUT_MS, false);
	if (st >= 0 && len >= GX_HDR + 8) {
		memcpy(&rate, r + GX_HDR, 8);
		g->dev_rate = (u32)(le64_to_cpu(rate) >> 32);
		dev_info(&g->pdev->dev, "current rate (6): %u Hz\n", g->dev_rate);
	}
	kfree(r);
}

/* ------------------------------------------------------------------ */
/* Hardware stream (§3.3, §3.4, §4)                                    */

static unsigned int gx_fpp(unsigned int ch)
{
	return 1024 / ch;	/* §3.3: a page holds 1024 32-bit words */
}

static bool gx_ch_ok(unsigned int ch)
{
	/* §3.3: frames per page must be whole and hold a whole 8-frame block */
	return ch && is_power_of_2(ch) && gx_fpp(ch) >= 8;
}

/* §3.3: the kext's ring length, identical for both directions */
static unsigned int gx_kext_frames(struct galaxy *g)
{
	unsigned int d, f, frames = ~0u, step = 0;

	for (d = 0; d < 2; d++) {
		unsigned int fpp = gx_fpp(g->dir[d].channels);

		f = min_t(unsigned int, DIV_ROUND_UP(GX_TARGET_FRAMES, fpp), GX_AUDIO_PAGES) * fpp;
		frames = min(frames, f);
		step = max(step, fpp);
	}
	return rounddown(frames, step);
}

static unsigned int gx_max_frames(struct galaxy *g)
{
	unsigned int d, frames = (GX_FIELD_MAX) * 2;	/* 12-bit block field at 2 frames/block */

	for (d = 0; d < 2; d++)
		frames = min(frames, GX_AUDIO_PAGES * gx_fpp(g->dir[d].channels));
	return frames;
}

static unsigned int gx_frame_step(struct galaxy *g)
{
	return max3(gx_fpp(g->dir[0].channels), gx_fpp(g->dir[1].channels), 8u);
}

/* §3.4 getInputDmaSampleFrameIndex: block index in bits 27:16 of 0x4004 */
static unsigned int gx_hw_pos(struct galaxy *g)
{
	u32 v = gx_rd(g, GX_CH_PB_CFG);
	unsigned int frame;

	if (g->gone || !g->hw_frames)
		return 0;
	frame = ((v & 0x0fff0000) >> 16) * g->hw_fpb;
	if (frame >= g->hw_frames)
		frame = 0;
	return frame;
}

/* §4.2 performAudioEngineStop (also the §4.1.9 failure path). hw_lock held. */
static void gx_hw_stop_locked(struct galaxy *g)
{
	if (!g->hw_running)
		return;
	gx_sys(g, 0, GX_SYS_STREAM);			/* §4.2.2 system &= ~0x100 */
	if (!g->gone)
		gx_request(g, GX_MSG_STREAM_OFF, NULL, 0, NULL, NULL,
			   GX_STREAM_TIMEOUT_MS, true);	/* §4.2.2 message 9 */
	gx_wr(g, GX_CH_PB_PAGE, 0);			/* §4.2.3 */
	gx_wr(g, GX_CH_PB_CFG, 0);
	gx_wr(g, GX_CH_CAP_PAGE, 0);
	gx_wr(g, GX_CH_CAP_CFG, 0);
	gx_sys(g, 0, GX_SYS_AUDIO);			/* §4.2.4 system &= ~0x3 */
	g->hw_running = false;
	dev_info(&g->pdev->dev, "audio stream stopped (%d audio irqs)\n",
		 atomic_read(&g->audio_irqs));
}

/*
 * §4.1 steps 1-2 (stream disable, set rate) and the geometry of §3.3.
 * Runs from .prepare while the hardware is idle. hw_lock held.
 */
static int gx_hw_prepare_locked(struct galaxy *g, unsigned int rate, unsigned int frames)
{
	/*
	 * Geometry only. The firmware messages of §4.1 steps 1-2 (stream off,
	 * set rate) are sent by gx_hw_start_locked on the period thread: prepare
	 * can run on the audio server's realtime thread (xrun recovery), which
	 * must never wait on message round trips.
	 */
	g->hw_rate = rate;
	g->hw_frames = frames;
	g->hw_fpb = gx_fpb(rate);			/* §3.3 step 1 */
	return 0;
}

/* §4.1 steps 1-2: stream off, set rate. Period thread, hw_lock held. */
static int gx_hw_set_rate_locked(struct galaxy *g)
{
	__le64 r64 = cpu_to_le64((u64)g->hw_rate << 32);	/* §4.1.2: 32.32 fixed point */
	int st;

	gx_sys(g, 0, GX_SYS_STREAM);			/* §4.1.1 system &= ~0x100 */
	st = gx_request(g, GX_MSG_STREAM_OFF, NULL, 0, NULL, NULL,
			GX_STREAM_TIMEOUT_MS, true);	/* §4.1.1 message 9 */
	if (st < 0)
		return st;
	st = gx_request(g, GX_MSG_SET_RATE, &r64, sizeof(r64), NULL, NULL,
			GX_STREAM_TIMEOUT_MS, true);	/* §4.1.2 message 7 */
	if (st < 0)
		return st;
	if (st) {
		dev_err(&g->pdev->dev, "set rate %u: status %d\n", g->hw_rate, st);
		return -EIO;
	}
	g->dev_rate = g->hw_rate;
	return 0;
}

/*
 * Rewrite one direction's ATT entries from its (unchanged) buffer pages, as the
 * kext does on wake (TBBuffer::exitSleepMode). Done on every start: a stream
 * restart within one driver load otherwise came back with capture reading
 * digital silence (2026-12-14), and these writes are idempotent.
 */
static void gx_att_program_audio(struct galaxy *g, int dir, unsigned int first)
{
	struct gx_dir *dr = &g->dir[dir];
	unsigned int i;

	if (!dr->buf_ok)
		return;
	for (i = 0; i < GX_AUDIO_PAGES; i++)
		gx_wr(g, GX_ATT + 4 * (first + i),
		      (u32)(snd_sgbuf_get_addr(&dr->buf, i * 4096) >> 12));
}

/* §4.1 steps 6-8. Buffers were zeroed in .prepare (§4.1.5). hw_lock held. */
static int gx_hw_start_locked(struct galaxy *g)
{
	unsigned int out_words = g->hw_fpb * g->dir[SNDRV_PCM_STREAM_PLAYBACK].channels;
	unsigned int in_words = g->hw_fpb * g->dir[SNDRV_PCM_STREAM_CAPTURE].channels;
	unsigned int blocks = g->hw_frames / g->hw_fpb;
	u32 pb_cfg = GX_CFG_PB | (blocks - 1) << 12 | (out_words - 1);
	u32 cap_cfg = GX_CFG_CAP | (blocks - 1) << 12 | (in_words - 1);
	int st;

	if (g->gone)
		return -ENODEV;
	st = gx_hw_set_rate_locked(g);
	if (st)
		return st;
	/* §4.1.3: read 0x4010-0x401c, for the log only */
	dev_info(&g->pdev->dev, "start %u Hz: %u frames/buf, %u frames/block, %u blocks; ctrl regs %08x %08x %08x %08x\n",
		 g->hw_rate, g->hw_frames, g->hw_fpb, blocks,
		 gx_rd(g, GX_CH_CTRL_TX_PAGE), gx_rd(g, GX_CH_CTRL_TX_CFG),
		 gx_rd(g, GX_CH_CTRL_RX_PAGE), gx_rd(g, GX_CH_CTRL_RX_CFG));

	/*
	 * Restart hygiene (see gx_att_program_audio): acknowledge any interrupt
	 * status left from the previous run (polling mode never reads it; the
	 * kext's filter does on every interrupt, §5.1), and re-point the ATT at
	 * our audio pages. Log both so a restart can be compared with the first
	 * start after load.
	 */
	{
		u32 st0 = ioread32(g->bar + GX_IRQ_STATUS);
		u32 att0 = gx_rd(g, GX_ATT + 4 * GX_ATT_CAP_FIRST);

		gx_att_program_audio(g, SNDRV_PCM_STREAM_CAPTURE, GX_ATT_CAP_FIRST);
		gx_att_program_audio(g, SNDRV_PCM_STREAM_PLAYBACK, GX_ATT_PB_FIRST);
		dev_info(&g->pdev->dev, "start hygiene: irq status %08x, ATT[cap0] was %08x now %08x\n",
			 st0, att0, gx_rd(g, GX_ATT + 4 * GX_ATT_CAP_FIRST));
	}

	/* §4.1.6 / §3.4 stream descriptors */
	gx_wr(g, GX_CH_PB_PAGE, GX_ATT_PB_FIRST);
	gx_wr(g, GX_CH_PB_CFG, pb_cfg);
	gx_wr(g, GX_CH_CAP_PAGE, GX_ATT_CAP_FIRST);
	gx_wr(g, GX_CH_CAP_CFG, cap_cfg);
	dev_info(&g->pdev->dev, "stream regs: 0x4000=%03x 0x4004=%08x 0x4008=%03x 0x400c=%08x\n",
		 GX_ATT_PB_FIRST, pb_cfg, GX_ATT_CAP_FIRST, cap_cfg);

	gx_sys(g, GX_SYS_AUDIO, 0);			/* §4.1.7 system |= 0x3 */

	st = gx_request(g, GX_MSG_STREAM_ON, NULL, 0, NULL, NULL,
			GX_STREAM_TIMEOUT_MS, true);	/* §4.1.8 message 8 */
	if (st != 0) {
		/* §4.1.9: zero 0x4000-0x400c, system &= ~0x3 */
		dev_err(&g->pdev->dev, "stream enable (8) failed: %d\n", st);
		gx_wr(g, GX_CH_PB_PAGE, 0);
		gx_wr(g, GX_CH_PB_CFG, 0);
		gx_wr(g, GX_CH_CAP_PAGE, 0);
		gx_wr(g, GX_CH_CAP_CFG, 0);
		gx_sys(g, 0, GX_SYS_AUDIO);
		return st < 0 ? st : -EIO;
	}
	atomic_set(&g->audio_irqs, 0);			/* §4.1.8 zero the irq counter */
	gx_sys(g, GX_SYS_STREAM, 0);			/* §4.1.8 system |= 0x100 */
	g->hw_running = true;
	g->pos_seen = false;
	g->start_jiffies = jiffies;
	/*
	 * §4.1.10 waitForAudioStreamStable is not done here (trigger must not
	 * block for 2 s); the period thread logs when the position first moves.
	 */
	return 0;
}

static bool gx_pending(struct galaxy *g)
{
	return READ_ONCE(g->dir[0].start_pending) || READ_ONCE(g->dir[1].start_pending) ||
	       READ_ONCE(g->stop_pending);
}

/*
 * The deferred half of trigger, on the period thread. A stop runs only if
 * nothing is running or about to. A start brings the hardware up if needed
 * (§4.1 messages) and then waits, without blocking this thread, for the
 * ring to wrap: the hardware starts mid-ring, and ALSA's offsets are
 * absolute, so a direction goes live at the wrap with its pointer near 0
 * (see gx_wait_wrap's comment for the history).
 */
static void gx_service(struct galaxy *g)
{
	struct snd_pcm_substream *failed[2] = { NULL, NULL };
	bool stop, start, any, go = false;
	unsigned int d, pos = 0;
	int ret = 0;

	spin_lock_irq(&g->st_lock);
	stop = g->stop_pending;
	g->stop_pending = false;
	start = g->dir[0].start_pending || g->dir[1].start_pending;
	any = g->dir[0].running || g->dir[1].running || start;
	spin_unlock_irq(&g->st_lock);

	if (stop && !any) {
		mutex_lock(&g->hw_lock);
		g->wrap_wait = false;
		gx_hw_stop_locked(g);
		mutex_unlock(&g->hw_lock);
	}
	if (!start)
		return;

	mutex_lock(&g->hw_lock);
	if (!g->hw_running) {
		ret = g->hw_dead ? -ENODEV : gx_hw_start_locked(g);
		g->wrap_wait = false;
	}
	if (!ret && !g->wrap_wait) {
		g->wrap_wait = true;
		g->wrap_prev = gx_hw_pos(g);
		g->wrap_end = jiffies + msecs_to_jiffies(g->hw_rate ?
				g->hw_frames * 1000 / g->hw_rate + 50 : 200);
		mutex_unlock(&g->hw_lock);
		return;
	}
	if (!ret) {
		pos = gx_hw_pos(g);
		if (pos < g->wrap_prev) {
			go = true;
		} else if (time_after(jiffies, g->wrap_end)) {
			dev_warn(&g->pdev->dev, "no ring wrap within a buffer (position %u)\n", pos);
			go = true;
		} else {
			g->wrap_prev = pos;
			mutex_unlock(&g->hw_lock);
			return;
		}
		g->wrap_wait = false;
	}
	spin_lock_irq(&g->st_lock);
	for (d = 0; d < 2; d++) {
		struct gx_dir *dr = &g->dir[d];

		if (!dr->start_pending)
			continue;
		dr->start_pending = false;
		if (ret) {
			failed[d] = dr->ss;
			continue;
		}
		dr->last_pos = pos;
		dr->accum = 0;
		WRITE_ONCE(dr->running, true);
	}
	spin_unlock_irq(&g->st_lock);
	mutex_unlock(&g->hw_lock);
	if (go)
		dev_info(&g->pdev->dev, "aligned on ring wrap, position %u\n", pos);
	for (d = 0; d < 2; d++)
		if (failed[d])
			snd_pcm_stop_xrun(failed[d]);
}

/*
 * Period thread: polls the hardware position (§3.4) and calls
 * snd_pcm_period_elapsed (§3.5 option 2). It is a thread rather than an
 * hrtimer because the PCM is nonatomic: start/stop need message round trips
 * (§4.1, §4.2), so the trigger callback has to be allowed to sleep.
 */
static int gx_pcm_thread(void *arg)
{
	struct galaxy *g = arg;
	struct snd_pcm_substream *elapsed[2], *stop[2];
	unsigned int d, pos, n, interval;
	bool xrun;

	sched_set_fifo_low(current);
	while (!kthread_should_stop()) {
		gx_service(g);
		if (!READ_ONCE(g->dir[0].running) && !READ_ONCE(g->dir[1].running)) {
			if (gx_pending(g)) {
				usleep_range(500, 750);	/* waiting for the ring wrap */
				continue;
			}
			wait_event_interruptible(g->pcm_wq, READ_ONCE(g->dir[0].running) ||
						 READ_ONCE(g->dir[1].running) ||
						 gx_pending(g) || kthread_should_stop());
			continue;
		}

		/* tick at about a quarter period, between 250 us and 2 ms */
		interval = 2000;
		spin_lock_irq(&g->st_lock);
		for (d = 0; d < 2; d++) {
			struct snd_pcm_runtime *rt;

			if (!g->dir[d].running || !g->dir[d].ss)
				continue;
			rt = g->dir[d].ss->runtime;
			interval = min_t(unsigned int, interval,
					 div_u64((u64)rt->period_size * 250000, rt->rate));
		}
		spin_unlock_irq(&g->st_lock);
		interval = max(interval, 250u);
		usleep_range(interval, interval + interval / 4);

		mutex_lock(&g->pcm_iter_lock);
		pos = gx_hw_pos(g);
		if (READ_ONCE(g->hw_running) && !g->pos_seen) {
			if (pos) {
				g->pos_seen = true;
				dev_info(&g->pdev->dev, "hardware position moving (frame %u after %u ms, raw 0x4004=%08x)\n",
					 pos, jiffies_to_msecs(jiffies - g->start_jiffies),
					 gx_rd(g, GX_CH_PB_CFG));
			} else if (time_after(jiffies, g->start_jiffies + msecs_to_jiffies(2000))) {
				g->pos_seen = true;	/* warn once */
				dev_warn(&g->pdev->dev, "hardware position not moving 2 s after start (raw 0x4004=%08x)\n",
					 gx_rd(g, GX_CH_PB_CFG));
			}
		}
		/*
		 * §4.3 device-initiated rate change: the kext pauses, rebuilds the
		 * geometry and resumes. v0 stops the running substreams with an
		 * XRUN instead, so userspace re-prepares (which sends message 7
		 * with the ALSA rate again).
		 */
		xrun = READ_ONCE(g->hw_running) && READ_ONCE(g->dev_rate) &&
		       READ_ONCE(g->dev_rate) != READ_ONCE(g->hw_rate);
		if (xrun)
			dev_warn_ratelimited(&g->pdev->dev, "device rate %u Hz != stream rate %u Hz, stopping streams\n",
					     READ_ONCE(g->dev_rate), READ_ONCE(g->hw_rate));
		spin_lock_irq(&g->st_lock);
		for (d = 0; d < 2; d++) {
			struct gx_dir *dr = &g->dir[d];

			elapsed[d] = NULL;
			stop[d] = NULL;
			if (xrun && dr->running && dr->ss) {
				stop[d] = dr->ss;
				continue;
			}
			if (!dr->running || !dr->ss || !g->hw_frames)
				continue;
			if (g->gone) {
				elapsed[d] = dr->ss;	/* lets ALSA see the XRUN pointer */
				continue;
			}
			n = (pos + g->hw_frames - dr->last_pos) % g->hw_frames;
			dr->last_pos = pos;
			dr->accum += n;
			if (dr->accum >= dr->ss->runtime->period_size) {
				dr->accum %= dr->ss->runtime->period_size;
				elapsed[d] = dr->ss;
			}
		}
		spin_unlock_irq(&g->st_lock);
		for (d = 0; d < 2; d++) {
			if (elapsed[d])
				snd_pcm_period_elapsed(elapsed[d]);
			if (stop[d])
				snd_pcm_stop_xrun(stop[d]);
		}
		mutex_unlock(&g->pcm_iter_lock);
	}
	return 0;
}

/* ------------------------------------------------------------------ */
/* ALSA PCM                                                            */

static const struct snd_pcm_hardware gx_pcm_hw = {
	.info = SNDRV_PCM_INFO_MMAP | SNDRV_PCM_INFO_MMAP_VALID |
		SNDRV_PCM_INFO_INTERLEAVED | SNDRV_PCM_INFO_BLOCK_TRANSFER |
		SNDRV_PCM_INFO_JOINT_DUPLEX,
	.formats = SNDRV_PCM_FMTBIT_S32_LE,		/* §3.2 */
	.rates = SNDRV_PCM_RATE_KNOT,
	.buffer_bytes_max = GX_AUDIO_BYTES,
	.period_bytes_min = 4 * 32,
	.period_bytes_max = GX_AUDIO_BYTES / 2,
	.periods_min = 2,
	.periods_max = 1024,
};

static int gx_pcm_open(struct snd_pcm_substream *ss)
{
	struct galaxy *g = snd_pcm_substream_chip(ss);
	struct snd_pcm_runtime *rt = ss->runtime;
	struct gx_dir *dr = &g->dir[ss->stream];
	struct gx_dir *other = &g->dir[!ss->stream];
	unsigned int frames;
	int ret;

	if (g->hw_dead)
		return -ENODEV;
	rt->hw = gx_pcm_hw;
	rt->hw.channels_min = dr->channels;
	rt->hw.channels_max = dr->channels;
	rt->hw.rate_min = g->rates[0];
	rt->hw.rate_max = g->rates[g->rate_list.count - 1];
	rt->hw.period_bytes_min = 32 * 4 * dr->channels;

	ret = snd_pcm_hw_constraint_list(rt, 0, SNDRV_PCM_HW_PARAM_RATE, &g->rate_list);
	if (ret < 0)
		return ret;
	if (fixed_buffer) {
		frames = gx_kext_frames(g);
		ret = snd_pcm_hw_constraint_minmax(rt, SNDRV_PCM_HW_PARAM_BUFFER_SIZE,
						   frames, frames);
	} else {
		ret = snd_pcm_hw_constraint_step(rt, 0, SNDRV_PCM_HW_PARAM_BUFFER_SIZE,
						 gx_frame_step(g));
		if (ret >= 0)
			ret = snd_pcm_hw_constraint_minmax(rt, SNDRV_PCM_HW_PARAM_BUFFER_SIZE,
							   gx_frame_step(g) * 2, gx_max_frames(g));
	}
	if (ret < 0)
		return ret;

	/* one hardware stream: a second direction must match the first */
	mutex_lock(&g->hw_lock);
	if (other->configured) {
		ret = snd_pcm_hw_constraint_single(rt, SNDRV_PCM_HW_PARAM_RATE, other->rate);
		if (ret >= 0)
			ret = snd_pcm_hw_constraint_single(rt, SNDRV_PCM_HW_PARAM_BUFFER_SIZE,
							   other->frames);
	}
	mutex_unlock(&g->hw_lock);
	if (ret < 0)
		return ret;

	spin_lock_irq(&g->st_lock);
	dr->ss = ss;
	spin_unlock_irq(&g->st_lock);
	return 0;
}

static int gx_pcm_close(struct snd_pcm_substream *ss)
{
	struct galaxy *g = snd_pcm_substream_chip(ss);

	spin_lock_irq(&g->st_lock);
	g->dir[ss->stream].ss = NULL;
	spin_unlock_irq(&g->st_lock);
	return 0;
}

static int gx_pcm_hw_params(struct snd_pcm_substream *ss, struct snd_pcm_hw_params *p)
{
	struct galaxy *g = snd_pcm_substream_chip(ss);
	struct gx_dir *dr = &g->dir[ss->stream];
	struct gx_dir *other = &g->dir[!ss->stream];
	unsigned int rate = params_rate(p), frames = params_buffer_size(p);
	int ret = 0;

	mutex_lock(&g->hw_lock);
	if (other->configured && (other->rate != rate || other->frames != frames)) {
		dev_info(&g->pdev->dev, "%s wants %u Hz/%u frames but the other direction runs %u Hz/%u frames\n",
			 ss->stream ? "capture" : "playback", rate, frames, other->rate, other->frames);
		ret = -EBUSY;
	} else {
		dr->configured = true;
		dr->rate = rate;
		dr->frames = frames;
	}
	mutex_unlock(&g->hw_lock);
	if (ret)
		return ret;

	snd_pcm_set_runtime_buffer(ss, &dr->buf);
	ss->runtime->dma_bytes = params_buffer_bytes(p);
	return 0;
}

static int gx_pcm_hw_free(struct snd_pcm_substream *ss)
{
	struct galaxy *g = snd_pcm_substream_chip(ss);
	struct gx_dir *dr = &g->dir[ss->stream];

	mutex_lock(&g->hw_lock);
	dr->configured = false;
	if (ss->stream == SNDRV_PCM_STREAM_PLAYBACK)
		memset(dr->buf.area, 0, dr->buf.bytes);	/* never loop stale audio */
	mutex_unlock(&g->hw_lock);
	snd_pcm_set_runtime_buffer(ss, NULL);
	return 0;
}

static int gx_pcm_prepare(struct snd_pcm_substream *ss)
{
	struct galaxy *g = snd_pcm_substream_chip(ss);
	struct snd_pcm_runtime *rt = ss->runtime;
	struct gx_dir *dr = &g->dir[ss->stream];
	int ret = 0;

	mutex_lock(&g->hw_lock);
	if (g->hw_dead || g->gone) {
		ret = -ENODEV;
	} else if (g->hw_running) {
		/* the other direction owns the running stream */
		if (rt->rate != g->hw_rate || rt->buffer_size != g->hw_frames)
			ret = -EBUSY;
		else
			memset(dr->buf.area, 0, dr->buf.bytes);
	} else {
		ret = gx_hw_prepare_locked(g, rt->rate, rt->buffer_size);
		/*
		 * §4.1.5 zeroes both buffers at start; here it happens at prepare,
		 * before the app pre-fills. The other direction's buffer is left
		 * alone if it is configured (it may already hold pre-filled audio).
		 */
		if (!ret) {
			memset(dr->buf.area, 0, dr->buf.bytes);
			if (!g->dir[!ss->stream].configured)
				memset(g->dir[!ss->stream].buf.area, 0, g->dir[!ss->stream].buf.bytes);
		}
	}
	mutex_unlock(&g->hw_lock);
	return ret;
}

/*
 * The hardware does not start at block 0: 2 ms after stream-on the position
 * already reads ~3000 frames into the 4032-frame ring (2026-12-14). The kext
 * never assumes a start position either; IOAudioEngine aligns on the wrap
 * interrupt (takeTimeStamp, §3.5, §4.1.10). ALSA's buffer offsets are
 * absolute, so wait here (the PCM is nonatomic) until the position wraps to
 * the start of the ring: from then on the pointer starts near 0 and the data
 * an application pre-filled at offset 0 is the next thing played. At most one
 * ring (84 ms at 48 kHz). hw_lock held.
 */
static void __maybe_unused gx_wait_wrap(struct galaxy *g)
{
	unsigned long end;
	unsigned int prev, pos;

	if (!g->hw_rate || !g->hw_frames || g->gone)
		return;
	end = jiffies + msecs_to_jiffies(g->hw_frames * 1000 / g->hw_rate + 50);
	prev = gx_hw_pos(g);
	while (time_before(jiffies, end)) {
		usleep_range(100, 200);
		pos = gx_hw_pos(g);
		if (pos < prev)
			return;
		prev = pos;
	}
	dev_warn(&g->pdev->dev, "no ring wrap within a buffer (position %u)\n", prev);
}

static int gx_pcm_trigger(struct snd_pcm_substream *ss, int cmd)
{
	struct galaxy *g = snd_pcm_substream_chip(ss);
	struct gx_dir *dr = &g->dir[ss->stream];
	unsigned long flags;
	bool any;

	/*
	 * Called on the audio server's realtime thread: record the request and
	 * let the period thread do the work (gx_service). Never sleep here.
	 */
	switch (cmd) {
	case SNDRV_PCM_TRIGGER_START:
		if (READ_ONCE(g->hw_dead) || READ_ONCE(g->gone))
			return -ENODEV;
		spin_lock_irqsave(&g->st_lock, flags);
		WRITE_ONCE(dr->running, false);
		WRITE_ONCE(dr->start_pending, true);
		g->stop_pending = false;
		spin_unlock_irqrestore(&g->st_lock, flags);
		wake_up(&g->pcm_wq);
		return 0;
	case SNDRV_PCM_TRIGGER_STOP:
		spin_lock_irqsave(&g->st_lock, flags);
		WRITE_ONCE(dr->running, false);
		WRITE_ONCE(dr->start_pending, false);
		any = g->dir[0].running || g->dir[1].running ||
		      g->dir[0].start_pending || g->dir[1].start_pending;
		if (!any)
			g->stop_pending = true;
		spin_unlock_irqrestore(&g->st_lock, flags);
		if (any && ss->stream == SNDRV_PCM_STREAM_PLAYBACK)
			memset(dr->buf.area, 0, dr->buf.bytes);	/* capture goes on: play silence */
		wake_up(&g->pcm_wq);
		return 0;
	default:
		return -EINVAL;
	}
}

static snd_pcm_uframes_t gx_pcm_pointer(struct snd_pcm_substream *ss)
{
	struct galaxy *g = snd_pcm_substream_chip(ss);

	if (g->gone)
		return SNDRV_PCM_POS_XRUN;
	if (!READ_ONCE(g->dir[ss->stream].running))
		return 0;			/* started, not live until the ring wraps */
	return gx_hw_pos(g);
}

/* Wait out a period-thread iteration, which may hold @ss. */
static int gx_pcm_sync_stop(struct snd_pcm_substream *ss)
{
	struct galaxy *g = snd_pcm_substream_chip(ss);

	mutex_lock(&g->pcm_iter_lock);
	mutex_unlock(&g->pcm_iter_lock);
	return 0;
}

static const struct snd_pcm_ops gx_pcm_ops = {
	.open = gx_pcm_open,
	.close = gx_pcm_close,
	.hw_params = gx_pcm_hw_params,
	.hw_free = gx_pcm_hw_free,
	.prepare = gx_pcm_prepare,
	.trigger = gx_pcm_trigger,
	.pointer = gx_pcm_pointer,
	.sync_stop = gx_pcm_sync_stop,
};

/* §3.1: two fixed 252-page buffers below 4 GiB, mapped through the ATT */
static int gx_alloc_audio(struct galaxy *g, int d, unsigned int first)
{
	struct gx_dir *dr = &g->dir[d];
	unsigned int i;
	dma_addr_t a;
	int ret;

	ret = snd_dma_alloc_pages(SNDRV_DMA_TYPE_DEV, &g->pdev->dev, GX_AUDIO_BYTES, &dr->buf);
	if (ret) {
		dev_info(&g->pdev->dev, "no contiguous %u KiB buffer, using scatter-gather\n",
			 GX_AUDIO_BYTES / 1024);
		ret = snd_dma_alloc_pages(SNDRV_DMA_TYPE_DEV_SG, &g->pdev->dev,
					  GX_AUDIO_BYTES, &dr->buf);
		if (ret)
			return ret;
	}
	dr->buf_ok = true;
	for (i = 0; i < GX_AUDIO_PAGES; i++) {
		a = snd_sgbuf_get_addr(&dr->buf, i * 4096);
		if ((a & 0xfff) || (u64)a + 4096 > (1ULL << 32)) {
			dev_err(&g->pdev->dev, "audio page %u at %pad is not a 4 KiB page below 4 GiB\n",
				i, &a);
			return -ENOMEM;
		}
	}
	memset(dr->buf.area, 0, dr->buf.bytes);
	for (i = 0; i < GX_AUDIO_PAGES; i++) {	/* §3.1 programAttEntry */
		a = snd_sgbuf_get_addr(&dr->buf, i * 4096);
		gx_wr(g, GX_ATT + 4 * (first + i), (u32)(a >> 12));
	}
	return 0;
}

static int gx_create_card(struct galaxy *g)
{
	struct snd_card *card;
	struct snd_pcm *pcm;
	int ret;

	g->dir[SNDRV_PCM_STREAM_PLAYBACK].channels = g->out_ch;	/* §6.5 byte 0x50 */
	g->dir[SNDRV_PCM_STREAM_CAPTURE].channels = g->in_ch;		/* §6.5 byte 0x51 */
	if (!gx_ch_ok(g->out_ch) || !gx_ch_ok(g->in_ch)) {
		dev_err(&g->pdev->dev, "unsupported channel counts %u out / %u in, no PCM\n",
			g->out_ch, g->in_ch);
		return -EINVAL;
	}
	if (fixed_buffer && gx_kext_frames(g) / 2 > GX_FIELD_MAX) {
		dev_err(&g->pdev->dev, "ring too long for the block field, no PCM\n");
		return -EINVAL;
	}

	ret = gx_alloc_audio(g, SNDRV_PCM_STREAM_CAPTURE, GX_ATT_CAP_FIRST);
	if (!ret)
		ret = gx_alloc_audio(g, SNDRV_PCM_STREAM_PLAYBACK, GX_ATT_PB_FIRST);
	if (ret)
		return ret;

	ret = snd_card_new(&g->pdev->dev, -1, "Galaxy32", THIS_MODULE, 0, &card);
	if (ret)
		return ret;
	g->card = card;
	strscpy(card->driver, "Galaxy", sizeof(card->driver));
	strscpy(card->shortname, g->name[0] ? g->name : "Galaxy32", sizeof(card->shortname));
	snprintf(card->longname, sizeof(card->longname),
		 "Antelope %s (serial %s, fw %s) at %s",
		 g->name[0] ? g->name : "Galaxy32", g->serial[0] ? g->serial : "?",
		 g->ver[0][0] ? g->ver[0] : "?", pci_name(g->pdev));

	ret = snd_pcm_new(card, "Galaxy32", 0, 1, 1, &pcm);
	if (ret)
		return ret;
	g->pcm = pcm;
	pcm->private_data = g;
	pcm->nonatomic = true;
	pcm->info_flags = SNDRV_PCM_INFO_JOINT_DUPLEX;
	strscpy(pcm->name, "Galaxy32", sizeof(pcm->name));
	snd_pcm_set_ops(pcm, SNDRV_PCM_STREAM_PLAYBACK, &gx_pcm_ops);
	snd_pcm_set_ops(pcm, SNDRV_PCM_STREAM_CAPTURE, &gx_pcm_ops);

	ret = snd_card_register(card);
	if (ret)
		return ret;
	dev_info(&g->pdev->dev, "ALSA card %d: %u out / %u in, S32_LE, %u rate(s) %u-%u Hz, %s buffer (%u frames)\n",
		 card->number, g->out_ch, g->in_ch, g->rate_list.count, g->rates[0],
		 g->rates[g->rate_list.count - 1], fixed_buffer ? "fixed" : "variable",
		 fixed_buffer ? gx_kext_frames(g) : gx_max_frames(g));
	return 0;
}

/* ------------------------------------------------------------------ */
/* /dev/galaxyN: raw code-10 messages for the Manager Server (§6.4)    */

static void gx_release_ref(struct kref *ref)
{
	struct galaxy *g = container_of(ref, struct galaxy, ref);
	unsigned int i;

	for (i = 0; i < g->q_count; i++)
		kfree(g->q[(g->q_head + i) % GX_QUEUE_LEN]);
	kfree(g->rxbuf);
	kfree(g);
}

static int gx_misc_open(struct inode *inode, struct file *f)
{
	struct galaxy *g = container_of(f->private_data, struct galaxy, misc);

	/* misc_open holds misc_mtx here, so remove cannot race the kref_get */
	if (atomic_cmpxchg(&g->misc_open, 0, 1))
		return -EBUSY;	/* one Manager Server at a time: reads would split */
	kref_get(&g->ref);
	f->private_data = g;
	return stream_open(inode, f);
}

static int gx_misc_release(struct inode *inode, struct file *f)
{
	struct galaxy *g = f->private_data;

	atomic_set(&g->misc_open, 0);
	kref_put(&g->ref, gx_release_ref);
	return 0;
}

static ssize_t gx_misc_read(struct file *f, char __user *buf, size_t count, loff_t *ppos)
{
	struct galaxy *g = f->private_data;
	struct gx_qmsg *m;
	ssize_t ret;

	for (;;) {
		spin_lock(&g->q_lock);
		if (g->q_count) {
			m = g->q[g->q_head];
			if (count < m->len) {
				spin_unlock(&g->q_lock);
				return -EMSGSIZE;	/* nothing consumed */
			}
			g->q_head = (g->q_head + 1) % GX_QUEUE_LEN;
			g->q_count--;
			spin_unlock(&g->q_lock);
			break;
		}
		spin_unlock(&g->q_lock);
		if (g->q_dead || g->gone)
			return -ENODEV;
		if (f->f_flags & O_NONBLOCK)
			return -EAGAIN;
		ret = wait_event_interruptible(g->q_wq, READ_ONCE(g->q_count) ||
					       g->q_dead || g->gone);
		if (ret)
			return ret;
	}
	ret = copy_to_user(buf, m->data, m->len) ? -EFAULT : m->len;
	kfree(m);
	return ret;
}

static ssize_t gx_misc_write(struct file *f, const char __user *buf, size_t count, loff_t *ppos)
{
	struct galaxy *g = f->private_data;
	u8 *msg;
	u32 hdr[4];
	int ret;

	if (count < GX_HDR || count > GX_MAX_MSG)
		return -EINVAL;
	msg = memdup_user(buf, count);
	if (IS_ERR(msg))
		return PTR_ERR(msg);
	memcpy(hdr, msg, GX_HDR);
	if (hdr[0] != GX_MAGIC || hdr[1] != count || hdr[2] != GX_MSG_CPANEL) {
		kfree(msg);
		return -EINVAL;
	}
	/* §6.4 userClientDaemonReceivedMessage: the whole message, header included */
	ret = gx_send_raw(g, msg, count, (f->f_flags & O_NONBLOCK) ? 0 : 1000);
	kfree(msg);
	if (ret == -EBUSY)
		return -EAGAIN;
	return ret ? ret : count;
}

static __poll_t gx_misc_poll(struct file *f, poll_table *wait)
{
	struct galaxy *g = f->private_data;
	__poll_t mask = 0;

	poll_wait(f, &g->q_wq, wait);
	if (READ_ONCE(g->q_count))
		mask |= EPOLLIN | EPOLLRDNORM;
	if (g->q_dead || g->gone)
		mask |= EPOLLHUP | EPOLLERR;
	else
		mask |= EPOLLOUT | EPOLLWRNORM;
	return mask;
}

static const struct file_operations gx_misc_fops = {
	.owner = THIS_MODULE,
	.open = gx_misc_open,
	.release = gx_misc_release,
	.read = gx_misc_read,
	.write = gx_misc_write,
	.poll = gx_misc_poll,
};

/* ------------------------------------------------------------------ */
/* Interrupt (optional, §5.1)                                          */

static irqreturn_t gx_irq(int irq, void *arg)
{
	struct galaxy *g = arg;
	u32 s;

	if (g->gone)
		return IRQ_NONE;
	s = ioread32(g->bar + GX_IRQ_STATUS);	/* assumed read-to-clear (§7 q5) */
	if (s == ~0u)
		return IRQ_NONE;
	if (s & 1)
		atomic_inc(&g->audio_irqs);	/* audio/wrap event, counted only */
	if (s & 2) {				/* control message pending */
		WRITE_ONCE(g->rx_kick, true);
		wake_up(&g->rx_wq);
	}
	return IRQ_HANDLED;
}

/* ------------------------------------------------------------------ */
/* Probe / remove                                                      */

/*
 * Every teardown path (remove, probe failure, surprise removal): stream
 * off, protocol stop, DMA off, ATT cleared, then free (§4.2, §6.3, §8.12).
 */
static void gx_teardown(struct galaxy *g)
{
	struct pci_dev *pdev = g->pdev;
	unsigned int d;

	if (g->card)
		snd_card_disconnect(g->card);	/* stops running substreams */

	mutex_lock(&g->hw_lock);
	g->hw_dead = true;
	gx_hw_stop_locked(g);
	mutex_unlock(&g->hw_lock);
	if (g->pcm_task) {
		kthread_stop(g->pcm_task);
		g->pcm_task = NULL;
	}

	if (g->misc_ok) {
		misc_deregister(&g->misc);
		g->misc_ok = false;
	}
	spin_lock(&g->q_lock);
	g->q_dead = true;
	spin_unlock(&g->q_lock);
	wake_up_interruptible_all(&g->q_wq);

	mutex_lock(&g->tx_lock);
	g->link_up = false;			/* no more sends from anyone */
	mutex_unlock(&g->tx_lock);
	if (g->rx_task) {
		kthread_stop(g->rx_task);
		g->rx_task = NULL;
	}

	gx_stop_protocol(g);			/* §6.3 */
	gx_sys_write(g, 0);			/* §8.12: system = 0 (DMA off) */
	gx_att_clear(g, 0, GX_ATT_ENTRIES);	/* nothing may point at our memory */
	if (g->irq > 0) {
		free_irq(g->irq, g);
		g->irq = 0;
	}
	if (g->msi)
		pci_free_irq_vectors(pdev);
	g->msi = false;

	if (g->card) {
		snd_card_free(g->card);		/* waits for the last close */
		g->card = NULL;
	}
	for (d = 0; d < 2; d++) {
		if (g->dir[d].buf_ok)
			snd_dma_free_pages(&g->dir[d].buf);
		g->dir[d].buf_ok = false;
	}
	if (g->rx)
		dma_free_coherent(&pdev->dev, GX_RING, g->rx, g->rxd);
	if (g->tx)
		dma_free_coherent(&pdev->dev, GX_RING, g->tx, g->txd);
	g->rx = g->tx = NULL;
	pci_clear_master(pdev);
	if (g->q_dropped)
		dev_info(&pdev->dev, "%lu code-10 message(s) were dropped\n", g->q_dropped);
}

static void gx_assign_work_fn(struct work_struct *work);
static DECLARE_WORK(gx_assign_work, gx_assign_work_fn);

static int gx_probe(struct pci_dev *pdev, const struct pci_device_id *id)
{
	struct galaxy *g;
	unsigned int d;
	int ret;

	if (!pci_resource_start(pdev, 0) || pci_resource_len(pdev, 0) < 0x9000 ||
	    !pdev->resource[0].parent) {
		/*
		 * Hot-plugged while the module was loaded: the PCI core left the
		 * classless BAR unassigned. pciehp holds the rescan lock while it
		 * probes us, so assign it from a work item, which re-attaches.
		 */
		dev_info(&pdev->dev, "BAR0 not assigned (%pR): assigning it, then probing again\n",
			 &pdev->resource[0]);
		schedule_work(&gx_assign_work);
		return -ENODEV;
	}

	g = kzalloc(sizeof(*g), GFP_KERNEL);
	if (!g)
		return -ENOMEM;
	g->rxbuf = kmalloc(GX_RING, GFP_KERNEL);
	if (!g->rxbuf) {
		kfree(g);
		return -ENOMEM;
	}
	kref_init(&g->ref);
	g->pdev = pdev;
	g->id = -1;
	spin_lock_init(&g->sys_lock);
	mutex_init(&g->tx_lock);
	mutex_init(&g->req_lock);
	spin_lock_init(&g->req_slock);
	init_waitqueue_head(&g->req_wq);
	init_waitqueue_head(&g->rx_wq);
	spin_lock_init(&g->q_lock);
	init_waitqueue_head(&g->q_wq);
	atomic_set(&g->misc_open, 0);
	mutex_init(&g->hw_lock);
	spin_lock_init(&g->st_lock);
	init_waitqueue_head(&g->pcm_wq);
	mutex_init(&g->pcm_iter_lock);
	pci_set_drvdata(pdev, g);

	ret = pcim_enable_device(pdev);
	if (ret)
		goto err_free;
	ret = dma_set_mask_and_coherent(&pdev->dev, DMA_BIT_MASK(32));	/* §7 q8 */
	if (ret)
		goto err_free;
	g->bar = pcim_iomap(pdev, 0, 0);
	if (!g->bar) {
		ret = -ENOMEM;
		goto err_free;
	}
	dev_info(&pdev->dev, "BAR0 %pR mapped\n", &pdev->resource[0]);
	gx_sys_write(g, 0);			/* §2.1.4 systemWrite(0) */
	pci_set_master(pdev);			/* §2.2.8 */

	g->rx = dma_alloc_coherent(&pdev->dev, GX_RING, &g->rxd, GFP_KERNEL);
	g->tx = dma_alloc_coherent(&pdev->dev, GX_RING, &g->txd, GFP_KERNEL);
	if (!g->rx || !g->tx) {
		ret = -ENOMEM;
		goto err_teardown;
	}

	if (msi) {				/* §2.2.4: one MSI vector */
		ret = pci_alloc_irq_vectors(pdev, 1, 1, PCI_IRQ_MSI);
		if (ret < 0) {
			dev_warn(&pdev->dev, "no MSI (%d), polling only\n", ret);
		} else {
			g->msi = true;
			ret = request_irq(pci_irq_vector(pdev, 0), gx_irq, 0, "snd_galaxy", g);
			if (ret)
				dev_warn(&pdev->dev, "request_irq failed (%d), polling only\n", ret);
			else
				g->irq = pci_irq_vector(pdev, 0);
		}
	}
	if (!g->irq)
		pci_intx(pdev, 0);	/* polling: the device must not raise INTx on a shared line */

	ret = gx_start_protocol(g);
	if (ret)
		goto err_teardown;
	g->link_up = true;

	g->rx_task = kthread_run(gx_rx_thread, g, "galaxy-rx/%s", pci_name(pdev));
	if (IS_ERR(g->rx_task)) {
		ret = PTR_ERR(g->rx_task);
		g->rx_task = NULL;
		goto err_teardown;
	}
	if (g->irq)
		gx_sys(g, GX_SYS_MSGIRQ, 0);	/* §5.4: notifications on */

	gx_query(g);				/* §2.2 step 13 */

	g->pcm_task = kthread_run(gx_pcm_thread, g, "galaxy-pcm/%s", pci_name(pdev));
	if (IS_ERR(g->pcm_task)) {
		ret = PTR_ERR(g->pcm_task);
		g->pcm_task = NULL;
		goto err_teardown;
	}

	ret = gx_create_card(g);
	if (ret) {
		/* keep the control link and /dev/galaxyN; audio stays off */
		dev_warn(&pdev->dev, "no ALSA card (%d)\n", ret);
		if (g->card) {
			snd_card_free(g->card);
			g->card = NULL;
		}
		g->hw_dead = true;
		gx_att_clear(g, GX_ATT_CAP_FIRST, 2 * GX_AUDIO_PAGES);
		for (d = 0; d < 2; d++) {
			if (g->dir[d].buf_ok)
				snd_dma_free_pages(&g->dir[d].buf);
			g->dir[d].buf_ok = false;
		}
	}

	g->id = ida_alloc(&gx_ida, GFP_KERNEL);
	if (g->id < 0) {
		ret = g->id;
		goto err_teardown;
	}
	snprintf(g->misc_name, sizeof(g->misc_name), "galaxy%d", g->id);
	g->misc.minor = MISC_DYNAMIC_MINOR;
	g->misc.name = g->misc_name;
	g->misc.fops = &gx_misc_fops;
	g->misc.mode = 0660;
	g->misc.parent = &pdev->dev;
	ret = misc_register(&g->misc);
	if (ret)
		goto err_teardown;
	g->misc_ok = true;
	dev_info(&pdev->dev, "/dev/%s ready (%s)\n", g->misc_name,
		 g->irq ? "MSI + polling" : "polling");
	return 0;

err_teardown:
	gx_teardown(g);
err_free:
	if (g->id >= 0)
		ida_free(&gx_ida, g->id);
	pci_set_drvdata(pdev, NULL);
	kref_put(&g->ref, gx_release_ref);
	return ret;
}

static void gx_remove(struct pci_dev *pdev)
{
	struct galaxy *g = pci_get_drvdata(pdev);

	/* §1 checkUnplugged: config space reads all-ones once the device is gone */
	if (!pci_device_is_present(pdev))
		g->gone = true;
	gx_teardown(g);
	ida_free(&gx_ida, g->id);
	kref_put(&g->ref, gx_release_ref);
}

static const struct pci_device_id gx_ids[] = {
	{ PCI_DEVICE(GX_VID, GX_DID) },
	{ }
};
MODULE_DEVICE_TABLE(pci, gx_ids);

static struct pci_driver gx_driver = {
	.name = "snd_galaxy",
	.id_table = gx_ids,
	.probe = gx_probe,
	.remove = gx_remove,
};

/*
 * The Galaxy reports PCI class 0x000000 and Linux never assigns resources to
 * classless devices (drivers/pci/setup-bus.c). Give it a class and let the
 * PCI core size its bridge window and assign BAR0, outside any device lock
 * (before the driver registers). Same as galaxy_probe.c.
 */
static void gx_assign_bar(void)
{
	struct pci_dev *dev = NULL;
	struct resource *r;

	while ((dev = pci_get_device(GX_VID, GX_DID, dev))) {
		r = &dev->resource[0];
		if (r->parent)
			continue;
		pr_info("snd_galaxy: %s BAR0 unassigned (%pR), class %06x: assigning\n",
			pci_name(dev), r, dev->class);
		dev->class = PCI_CLASS_MULTIMEDIA_AUDIO << 8;
		r->end = resource_size(r) - 1;
		r->start = 0;
		r->flags |= IORESOURCE_UNSET;
		pci_lock_rescan_remove();
		if (dev->bus->self)
			pci_assign_unassigned_bridge_resources(dev->bus->self);
		pci_unlock_rescan_remove();
		pr_info("snd_galaxy: %s BAR0 now %pR\n", pci_name(dev), r);
	}
}

/* The hot-plug path: assign, then attach every Galaxy still without a driver. */
static void gx_assign_work_fn(struct work_struct *work)
{
	struct pci_dev *dev = NULL;

	gx_assign_bar();
	while ((dev = pci_get_device(GX_VID, GX_DID, dev)))
		if (!dev->dev.driver && dev->resource[0].parent)
			if (device_attach(&dev->dev) < 0)
				pr_warn("snd_galaxy: %s: attach after BAR assignment failed\n",
					pci_name(dev));
}

static int __init gx_init(void)
{
	gx_assign_bar();
	return pci_register_driver(&gx_driver);
}

static void __exit gx_exit(void)
{
	cancel_work_sync(&gx_assign_work);
	pci_unregister_driver(&gx_driver);
	ida_destroy(&gx_ida);
}

module_init(gx_init);
module_exit(gx_exit);

MODULE_DESCRIPTION("Antelope Galaxy 32 Thunderbolt: control link, Manager Server device, ALSA PCM");
MODULE_LICENSE("GPL");
