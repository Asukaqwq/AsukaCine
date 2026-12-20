package localserve

import (
	"bytes"
	"image"
	"image/draw"
	"image/jpeg"
	"image/png"
	"math"
)

const (
	// 单张超过该体积的既有缓存命中时触发惰性自愈检查（<512KB 直接跳过，零额外开销）
	healSizeThreshold = 512 * 1024
	defaultMaxWidth   = 2560
	defaultRawMaxH    = 1920
)

// downscaleOversized 对忽略 maxHeight 下发 2K~7K 巨图的上游（如极影视）做落盘前高质量预缩放：
// - 先用 DecodeConfig 仅读头部尺寸（微秒级），尺寸合适直接原样返回，零重编码开销；
// - 仅对超限的 JPEG / PNG 使用二维可分离精确面积平均（Area/Box）抗锯齿缩放；
// - PNG 走预乘 Alpha 通道平均，避免 ClearLogo 透明边缘发黑；
// - 若压缩后体积未变小，仍返回原字节。
func downscaleOversized(b []byte, wantH int) []byte {
	if len(b) == 0 {
		return b
	}
	cfg, format, err := image.DecodeConfig(bytes.NewReader(b))
	if err != nil || (format != "jpeg" && format != "png") {
		return b
	}
	if cfg.Width <= 0 || cfg.Height <= 0 {
		return b
	}

	capH := defaultRawMaxH
	if wantH > 0 {
		capH = wantH * 2
		if capH < 600 {
			capH = 600
		}
		if capH > 1440 {
			capH = 1440
		}
	}
	capW := defaultMaxWidth

	// 留 20% 容差，避免标准 Emby 服务端已按 maxHeight 缩好的图片被二次重编码
	if cfg.Height <= capH*12/10 && cfg.Width <= capW*12/10 {
		return b
	}

	scaleH := float64(capH) / float64(cfg.Height)
	scaleW := float64(capW) / float64(cfg.Width)
	scale := scaleH
	if scaleW < scale {
		scale = scaleW
	}
	if scale >= 1.0 {
		return b
	}

	dstW := int(math.Round(float64(cfg.Width) * scale))
	dstH := int(math.Round(float64(cfg.Height) * scale))
	if dstW < 1 {
		dstW = 1
	}
	if dstH < 1 {
		dstH = 1
	}

	src, _, err := image.Decode(bytes.NewReader(b))
	if err != nil {
		return b
	}

	dst := resizeAreaNRGBA(src, dstW, dstH)

	var out bytes.Buffer
	out.Grow(len(b) / 4)
	switch format {
	case "jpeg":
		err = jpeg.Encode(&out, dst, &jpeg.Options{Quality: 88})
	case "png":
		err = png.Encode(&out, dst)
	default:
		return b
	}
	if err != nil || out.Len() == 0 || out.Len() >= len(b) {
		return b
	}
	return out.Bytes()
}

// resizeAreaNRGBA 行优先流式两趟面积平均缩小（水平单行 -> 垂直累加行），数学与预乘 Alpha 完全一致；
// 彻底消除 dstW×srcH×4（4K~7K 原图达 164MB+）巨型中间矩阵，改为 L1/L2 友好的顺序访存。
func resizeAreaNRGBA(src image.Image, dstW, dstH int) *image.NRGBA {
	sb := src.Bounds()
	srcW := sb.Dx()
	srcH := sb.Dy()

	// 统一为紧致 NRGBA 缓冲（避免每像素接口虚调用）
	var nrgba *image.NRGBA
	if existing, ok := src.(*image.NRGBA); ok && sb.Min.X == 0 && sb.Min.Y == 0 {
		nrgba = existing
	} else {
		nrgba = image.NewNRGBA(image.Rect(0, 0, srcW, srcH))
		draw.Draw(nrgba, nrgba.Bounds(), src, sb.Min, draw.Src)
	}

	// 预计算水平映射 span
	type span struct {
		i0, i1 int
		w0, w1 float32
		inv    float32
	}
	xSpans := make([]span, dstW)
	xScale := float64(srcW) / float64(dstW)
	for dx := 0; dx < dstW; dx++ {
		x0 := float64(dx) * xScale
		x1 := float64(dx+1) * xScale
		ix0 := int(math.Floor(x0))
		ix1 := int(math.Ceil(x1)) - 1
		if ix0 < 0 {
			ix0 = 0
		}
		if ix1 >= srcW {
			ix1 = srcW - 1
		}
		w0 := float32(minF(x1, float64(ix0+1)) - maxF(x0, float64(ix0)))
		w1 := float32(minF(x1, float64(ix1+1)) - maxF(x0, float64(ix1)))
		xSpans[dx] = span{i0: ix0, i1: ix1, w0: w0, w1: w1, inv: float32(1.0 / (x1 - x0))}
	}

	// 仅保留单行水平缓冲 + 单行垂直累加缓冲（2560 宽仅 80KB）
	rowBuf := make([]float32, dstW*4)
	accRow := make([]float32, dstW*4)
	dst := image.NewNRGBA(image.Rect(0, 0, dstW, dstH))
	yScale := float64(srcH) / float64(dstH)

	cachedSY := -1
	shrinkRow := func(sy int) {
		if sy == cachedSY {
			return
		}
		cachedSY = sy
		rowOff := sy * nrgba.Stride
		pix := nrgba.Pix
		for dx := 0; dx < dstW; dx++ {
			sp := xSpans[dx]
			var sr, sg, sbv, sa float32
			for sx := sp.i0; sx <= sp.i1; sx++ {
				var w float32 = 1.0
				if sx == sp.i0 {
					w = sp.w0
				} else if sx == sp.i1 {
					w = sp.w1
				}
				if w <= 0 {
					continue
				}
				p := rowOff + sx*4
				a := float32(pix[p+3])
				wa := w * (a * (1.0 / 255.0))
				sr += float32(pix[p]) * wa
				sg += float32(pix[p+1]) * wa
				sbv += float32(pix[p+2]) * wa
				sa += a * w
			}
			to := dx * 4
			rowBuf[to] = sr * sp.inv
			rowBuf[to+1] = sg * sp.inv
			rowBuf[to+2] = sbv * sp.inv
			rowBuf[to+3] = sa * sp.inv
		}
	}

	for dy := 0; dy < dstH; dy++ {
		y0 := float64(dy) * yScale
		y1 := float64(dy+1) * yScale
		iy0 := int(math.Floor(y0))
		iy1 := int(math.Ceil(y1)) - 1
		if iy0 < 0 {
			iy0 = 0
		}
		if iy1 >= srcH {
			iy1 = srcH - 1
		}
		invH := float32(1.0 / (y1 - y0))
		for i := range accRow {
			accRow[i] = 0
		}
		for sy := iy0; sy <= iy1; sy++ {
			wy := float32(minF(y1, float64(sy+1)) - maxF(y0, float64(sy)))
			if wy <= 0 {
				continue
			}
			shrinkRow(sy)
			for i := 0; i < len(rowBuf); i++ {
				accRow[i] += rowBuf[i] * wy
			}
		}
		dstRow := dy * dst.Stride
		for dx := 0; dx < dstW; dx++ {
			to := dx * 4
			a := accRow[to+3] * invH
			p := dstRow + dx*4
			if a <= 0.5 {
				dst.Pix[p] = 0
				dst.Pix[p+1] = 0
				dst.Pix[p+2] = 0
				dst.Pix[p+3] = 0
			} else {
				invAlpha := 255.0 / a
				dst.Pix[p] = clampU8(accRow[to] * invH * invAlpha)
				dst.Pix[p+1] = clampU8(accRow[to+1] * invH * invAlpha)
				dst.Pix[p+2] = clampU8(accRow[to+2] * invH * invAlpha)
				dst.Pix[p+3] = clampU8(a)
			}
		}
	}
	return dst
}

func minF(a, b float64) float64 {
	if a < b {
		return a
	}
	return b
}

func maxF(a, b float64) float64 {
	if a > b {
		return a
	}
	return b
}

func clampU8(v float32) uint8 {
	if v <= 0 {
		return 0
	}
	if v >= 255 {
		return 255
	}
	return uint8(v + 0.5)
}
