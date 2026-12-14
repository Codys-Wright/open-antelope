// SPDX-License-Identifier: GPL-2.0-or-later
/*
 * galaxy_probe: first contact with an Antelope Galaxy 32 over Thunderbolt.
 *
 * Brings up the control-message link only (two DMA rings + the mailbox),
 * asks the device for its info (3), channel counts (4) and sample rates (5),
 * logs the replies, and stops the link again. No audio stream, no set-rate,
 * no stream on/off, no interrupts (polling), no firmware/update path.
 *
 * Register and protocol facts: notes/2026-12-14_kext-static-analysis.md
 * (§1 register access, §3.4 stream registers, §6 control messages).
 *
 * The Galaxy reports PCI class 0x000000 and Linux never assigns resources
 * to classless devices (drivers/pci/setup-bus.c), so module init gives it a
 * class and sizes its bridge before the driver registers.
 */
#include <linux/module.h>
#include <linux/pci.h>
#include <linux/dma-mapping.h>
#include <linux/delay.h>
#include <linux/jiffies.h>

#define GX_VID		0x1d4b
#define GX_DID		0xa2d0	/* normal mode; 0xb2d0 (update mode) is never touched */

#define GX_SYS		0x0000	/* write-only: 0x3 audio DMA, 0xC ctrl DMA */
#define GX_SYS_CTRL	0x000c
#define GX_CH_CTRL_TX_PAGE	0x4010
#define GX_CH_CTRL_TX_CFG	0x4014
#define GX_CH_CTRL_RX_PAGE	0x4018
#define GX_CH_CTRL_RX_CFG	0x401c
#define GX_ATT		0x6000	/* 512 page-frame entries */
#define GX_MBOX_CTRL	0x8000	/* w: 1 start, 2 stop, 0 idle; r: bit0 running */
#define GX_MBOX_INFO	0x8004
#define GX_MBOX_TX	0x8008	/* w: our write index; r: device read index */
#define GX_MBOX_RX	0x800c	/* w: our read index; r: device write index */

#define GX_MAGIC	0x65494350	/* "PCIe" */
#define GX_BLK		128
#define GX_NBLK		128
#define GX_RING		(GX_BLK * GX_NBLK)	/* 16 KiB = 4 pages */
#define GX_HDR		16
#define GX_MAX_MSG	0x500

struct gx {
	struct pci_dev *pdev;
	void __iomem *bar;
	u32 sys;		/* shadow of the write-only system register */
	u8 *rx, *tx;
	dma_addr_t rxd, txd;
	unsigned int rx_rd, tx_wr;
};

static inline u32 gx_rd(struct gx *g, u32 off)
{
	return ioread32(g->bar + off);
}

static inline void gx_wr(struct gx *g, u32 off, u32 v)
{
	iowrite32(v, g->bar + off);
}

static void gx_sys(struct gx *g, u32 set, u32 clear)
{
	g->sys = (g->sys | set) & ~clear;
	gx_wr(g, GX_SYS, g->sys);
}

/* Receive blocks are pre-filled so a landed DMA write can be told apart. */
static void gx_erase(u8 *blk)
{
	u32 *w = (u32 *)blk;
	int i;

	for (i = 0; i < GX_BLK / 4; i++)
		WRITE_ONCE(w[i], 0xFEEDF00Du + (u32)i * 0x1B74D9B1u);
}

static bool gx_erased(const u8 *blk)
{
	const u32 *w = (const u32 *)blk;
	int i;

	for (i = 0; i < GX_BLK / 4; i++)
		if (READ_ONCE(w[i]) != 0xFEEDF00Du + (u32)i * 0x1B74D9B1u)
			return false;
	return true;
}

static bool gx_wait_block(struct gx *g, unsigned int blk)
{
	int t;

	for (t = 0; t < 25; t++) {
		dma_rmb();
		if (!gx_erased(g->rx + (blk & (GX_NBLK - 1)) * GX_BLK))
			return true;
		usleep_range(2000, 2500);
	}
	return false;
}

static void gx_stop_protocol(struct gx *g)
{
	unsigned long end;

	if (gx_rd(g, GX_MBOX_CTRL) & 1) {
		gx_wr(g, GX_MBOX_CTRL, 2);
		end = jiffies + msecs_to_jiffies(2000);
		while ((gx_rd(g, GX_MBOX_CTRL) & 1) && time_before(jiffies, end))
			usleep_range(1000, 2000);
		gx_wr(g, GX_MBOX_CTRL, 0);
	}
	gx_wr(g, GX_CH_CTRL_TX_PAGE, 0);
	gx_wr(g, GX_CH_CTRL_TX_CFG, 0);
	gx_wr(g, GX_CH_CTRL_RX_PAGE, 0);
	gx_wr(g, GX_CH_CTRL_RX_CFG, 0);
	gx_sys(g, 0, GX_SYS_CTRL);
}

static int gx_start_protocol(struct gx *g)
{
	unsigned long end;
	int i;

	gx_stop_protocol(g);

	/* ATT: pages 0-3 = device->host ring, 4-7 = host->device ring */
	for (i = 0; i < 4; i++) {
		gx_wr(g, GX_ATT + 4 * i, (u32)((g->rxd + i * PAGE_SIZE) >> 12));
		gx_wr(g, GX_ATT + 4 * (4 + i), (u32)((g->txd + i * PAGE_SIZE) >> 12));
	}

	gx_wr(g, GX_CH_CTRL_TX_PAGE, 4);
	gx_wr(g, GX_CH_CTRL_TX_CFG, 0xA007F01F);
	gx_wr(g, GX_CH_CTRL_RX_PAGE, 0);
	gx_wr(g, GX_CH_CTRL_RX_CFG, 0xE007F01F);
	gx_sys(g, GX_SYS_CTRL, 0);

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
		if (time_after(jiffies, end)) {
			dev_err(&g->pdev->dev, "control protocol: no ack in 2 s (ctrl %08x)\n",
				gx_rd(g, GX_MBOX_CTRL));
			return -ETIMEDOUT;
		}
		usleep_range(1000, 2000);
	}
	dev_info(&g->pdev->dev, "control protocol running\n");
	return 0;
}

static int gx_send(struct gx *g, u32 code, const void *data, u32 len)
{
	u32 total = GX_HDR + len, hdr[4] = { GX_MAGIC, total, code, 0 };
	unsigned int nblk = DIV_ROUND_UP(total, GX_BLK), used, i, pos;
	u8 msg[GX_MAX_MSG];

	if (total > GX_MAX_MSG)
		return -EINVAL;
	used = (g->tx_wr - (gx_rd(g, GX_MBOX_TX) & (GX_NBLK - 1))) & (GX_NBLK - 1);
	if (used + nblk >= GX_NBLK)
		return -EBUSY;
	memcpy(msg, hdr, GX_HDR);
	if (len)
		memcpy(msg + GX_HDR, data, len);
	pos = g->tx_wr * GX_BLK;
	for (i = 0; i < total; i++)
		g->tx[(pos + i) % GX_RING] = msg[i];
	wmb();
	g->tx_wr = (g->tx_wr + nblk) & (GX_NBLK - 1);
	gx_wr(g, GX_MBOX_TX, g->tx_wr);
	return 0;
}

/* One message from the device->host ring into @out; returns its length. */
static int gx_recv(struct gx *g, u8 *out, unsigned int timeout_ms)
{
	unsigned long end = jiffies + msecs_to_jiffies(timeout_ms);
	unsigned int wr, nblk, i, pos;
	u32 hdr[4];

	for (;;) {
		wr = gx_rd(g, GX_MBOX_RX) & (GX_NBLK - 1);
		if (wr != g->rx_rd)
			break;
		if (time_after(jiffies, end))
			return -ETIMEDOUT;
		usleep_range(2000, 3000);
	}
	if (!gx_wait_block(g, g->rx_rd))
		return -EIO;
	dma_rmb();
	memcpy(hdr, g->rx + g->rx_rd * GX_BLK, GX_HDR);
	if (hdr[0] != GX_MAGIC || hdr[1] < GX_HDR || hdr[1] > GX_MAX_MSG) {
		dev_warn(&g->pdev->dev, "bad header %08x %08x %08x %08x\n",
			 hdr[0], hdr[1], hdr[2], hdr[3]);
		return -EPROTO;
	}
	nblk = DIV_ROUND_UP(hdr[1], GX_BLK);
	if (!gx_wait_block(g, g->rx_rd + nblk - 1))
		return -EIO;
	dma_rmb();
	pos = g->rx_rd * GX_BLK;
	for (i = 0; i < hdr[1]; i++)
		out[i] = g->rx[(pos + i) % GX_RING];
	for (i = 0; i < nblk; i++)
		gx_erase(g->rx + ((g->rx_rd + i) & (GX_NBLK - 1)) * GX_BLK);
	wmb();
	g->rx_rd = (g->rx_rd + nblk) & (GX_NBLK - 1);
	gx_wr(g, GX_MBOX_RX, g->rx_rd);
	return hdr[1];
}

/* Send @code with no data and wait for its reply, logging anything else. */
static int gx_request(struct gx *g, u32 code, u8 *reply)
{
	unsigned long end = jiffies + msecs_to_jiffies(5000);
	int len, ret;
	u32 rcode;

	ret = gx_send(g, code, NULL, 0);
	if (ret)
		return ret;
	while (time_before(jiffies, end)) {
		len = gx_recv(g, reply, 500);
		if (len == -ETIMEDOUT)
			continue;
		if (len < 0)
			return len;
		memcpy(&rcode, reply + 8, 4);
		if (rcode == (code | 0x80000000u))
			return len;
		dev_info(&g->pdev->dev, "unsolicited message code 0x%08x, %d bytes\n", rcode, len);
		print_hex_dump(KERN_INFO, "galaxy_probe unsolicited: ", DUMP_PREFIX_OFFSET,
			       16, 1, reply, min(len, 64), false);
	}
	return -ETIMEDOUT;
}

static void gx_query(struct gx *g)
{
	static u8 r[GX_MAX_MSG];
	u32 status, cnt, i, lo, hi;
	int len;

	len = gx_request(g, 3, r);
	if (len >= GX_HDR) {
		memcpy(&status, r + 12, 4);
		dev_info(&g->pdev->dev, "info (3): status %u, %d bytes, name '%.20s' serial '%.16s' v '%.8s' '%.8s' '%.8s'\n",
			 status, len, r + 16, r + 16 + 0x14, r + 16 + 0x24,
			 r + 16 + 0x2c, r + 16 + 0x34);
		print_hex_dump(KERN_INFO, "galaxy_probe info: ", DUMP_PREFIX_OFFSET,
			       16, 1, r, len, true);
	} else {
		dev_err(&g->pdev->dev, "info (3) failed: %d\n", len);
		return;
	}

	len = gx_request(g, 4, r);
	if (len >= GX_HDR + 0x52) {
		dev_info(&g->pdev->dev, "channels (4): %d bytes, outputs %u, inputs %u\n",
			 len, r[16 + 0x50], r[16 + 0x51]);
		print_hex_dump(KERN_INFO, "galaxy_probe channels: ", DUMP_PREFIX_OFFSET,
			       16, 1, r, len, false);
	} else {
		dev_err(&g->pdev->dev, "channels (4) failed or short: %d\n", len);
	}

	len = gx_request(g, 5, r);
	if (len >= GX_HDR + 4) {
		cnt = r[16] | r[17] << 8;
		dev_info(&g->pdev->dev, "rates (5): %u range(s)\n", cnt);
		for (i = 0; i < cnt && GX_HDR + 4 + i * 8 + 8 <= (u32)len; i++) {
			memcpy(&lo, r + 16 + 4 + i * 8, 4);
			memcpy(&hi, r + 16 + 8 + i * 8, 4);
			dev_info(&g->pdev->dev, "  %u - %u Hz\n", lo, hi);
		}
	} else {
		dev_err(&g->pdev->dev, "rates (5) failed: %d\n", len);
	}
}

static int gx_probe(struct pci_dev *pdev, const struct pci_device_id *id)
{
	struct gx *g;
	int ret;

	if (!pci_resource_start(pdev, 0) || pci_resource_len(pdev, 0) < 0x9000 ||
	    !pdev->resource[0].parent) {
		dev_err(&pdev->dev, "BAR0 not assigned (%pR), giving up\n", &pdev->resource[0]);
		return -ENODEV;
	}
	g = devm_kzalloc(&pdev->dev, sizeof(*g), GFP_KERNEL);
	if (!g)
		return -ENOMEM;
	g->pdev = pdev;
	pci_set_drvdata(pdev, g);

	ret = pcim_enable_device(pdev);
	if (ret)
		return ret;
	pci_set_master(pdev);
	ret = dma_set_mask_and_coherent(&pdev->dev, DMA_BIT_MASK(32));
	if (ret)
		return ret;
	g->bar = pcim_iomap(pdev, 0, 0);
	if (!g->bar)
		return -ENOMEM;
	dev_info(&pdev->dev, "BAR0 %pR mapped\n", &pdev->resource[0]);

	g->rx = dma_alloc_coherent(&pdev->dev, GX_RING, &g->rxd, GFP_KERNEL);
	g->tx = dma_alloc_coherent(&pdev->dev, GX_RING, &g->txd, GFP_KERNEL);
	if (!g->rx || !g->tx) {
		ret = -ENOMEM;
		goto out_free;
	}

	g->sys = 0;
	gx_wr(g, GX_SYS, 0);

	ret = gx_start_protocol(g);
	if (!ret)
		gx_query(g);

	gx_stop_protocol(g);
	dev_info(&pdev->dev, "control protocol stopped (ctrl %08x)\n", gx_rd(g, GX_MBOX_CTRL));
	ret = 0;

out_free:
	/* nothing in the device may point at the rings once they are freed */
	if (g->bar) {
		int i;

		for (i = 0; i < 8; i++)
			gx_wr(g, GX_ATT + 4 * i, 0);
		gx_wr(g, GX_SYS, 0);
	}
	if (g->rx)
		dma_free_coherent(&pdev->dev, GX_RING, g->rx, g->rxd);
	if (g->tx)
		dma_free_coherent(&pdev->dev, GX_RING, g->tx, g->txd);
	g->rx = g->tx = NULL;
	pci_clear_master(pdev);
	return ret;
}

static void gx_remove(struct pci_dev *pdev)
{
}

static const struct pci_device_id gx_ids[] = {
	{ PCI_DEVICE(GX_VID, GX_DID) },
	{ }
};
MODULE_DEVICE_TABLE(pci, gx_ids);

static struct pci_driver gx_driver = {
	.name = "galaxy_probe",
	.id_table = gx_ids,
	.probe = gx_probe,
	.remove = gx_remove,
};

/*
 * Give the classless Galaxy a class and let the PCI core size its bridge
 * window and assign BAR0, outside any device lock (before the driver
 * registers).
 */
static void gx_assign_bar(void)
{
	struct pci_dev *dev = NULL;
	struct resource *r;

	while ((dev = pci_get_device(GX_VID, GX_DID, dev))) {
		r = &dev->resource[0];
		if (r->parent)
			continue;
		pr_info("galaxy_probe: %s BAR0 unassigned (%pR), class %06x: assigning\n",
			pci_name(dev), r, dev->class);
		dev->class = PCI_CLASS_MULTIMEDIA_AUDIO << 8;
		r->end = resource_size(r) - 1;
		r->start = 0;
		r->flags |= IORESOURCE_UNSET;
		pci_lock_rescan_remove();
		if (dev->bus->self)
			pci_assign_unassigned_bridge_resources(dev->bus->self);
		pci_unlock_rescan_remove();
		pr_info("galaxy_probe: %s BAR0 now %pR\n", pci_name(dev), r);
	}
}

static int __init gx_init(void)
{
	gx_assign_bar();
	return pci_register_driver(&gx_driver);
}

static void __exit gx_exit(void)
{
	pci_unregister_driver(&gx_driver);
}

module_init(gx_init);
module_exit(gx_exit);

MODULE_DESCRIPTION("Antelope Galaxy 32: control-link first contact (no audio)");
MODULE_LICENSE("GPL");
