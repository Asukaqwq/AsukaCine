package localserve

import (
	"bytes"
	"image"
	"image/color"
	"image/jpeg"
	"image/png"
	"testing"
)

func TestDownscaleOversizedJPEG(t *testing.T) {
	// 模拟极影视忽略 maxHeight 返回的 2000x3000 巨型 JPEG
	img := image.NewNRGBA(image.Rect(0, 0, 2000, 3000))
	for y := 0; y < 3000; y++ {
		for x := 0; x < 2000; x++ {
			img.SetNRGBA(x, y, color.NRGBA{
				R: uint8((x * 255) / 2000),
				G: uint8((y * 255) / 3000),
				B: uint8(((x + y) * 127) / 5000),
				A: 255,
			})
		}
	}
	var buf bytes.Buffer
	if err := jpeg.Encode(&buf, img, &jpeg.Options{Quality: 95}); err != nil {
		t.Fatal(err)
	}
	orig := buf.Bytes()

	out := downscaleOversized(orig, 330)
	if len(out) >= len(orig) {
		t.Fatalf("expected smaller output: orig=%d out=%d", len(orig), len(out))
	}
	cfg, format, err := image.DecodeConfig(bytes.NewReader(out))
	if err != nil {
		t.Fatalf("decode output config failed: %v", err)
	}
	if format != "jpeg" {
		t.Fatalf("format=%s want jpeg", format)
	}
	if cfg.Height != 660 || cfg.Width != 440 {
		t.Fatalf("dims=%dx%d want 440x660", cfg.Width, cfg.Height)
	}
}

func TestDownscalePreservesSmallAndPNGAlpha(t *testing.T) {
	// 1) 尺寸合适的图不应被重编码
	small := image.NewNRGBA(image.Rect(0, 0, 400, 600))
	var sbuf bytes.Buffer
	if err := jpeg.Encode(&sbuf, small, &jpeg.Options{Quality: 90}); err != nil {
		t.Fatal(err)
	}
	origSmall := sbuf.Bytes()
	gotSmall := downscaleOversized(origSmall, 330)
	if !bytes.Equal(origSmall, gotSmall) {
		t.Fatalf("small image should pass through untouched")
	}

	// 2) 非图片字节应原样返回
	raw := []byte("not-an-image")
	if !bytes.Equal(raw, downscaleOversized(raw, 330)) {
		t.Fatalf("non-image bytes should pass through untouched")
	}

	// 3) 巨型透明 PNG 缩放后应保留透明区域与不透明区域颜色
	bigPng := image.NewNRGBA(image.Rect(0, 0, 2000, 1200))
	for y := 0; y < 1200; y++ {
		for x := 0; x < 1000; x++ {
			bigPng.SetNRGBA(x, y, color.NRGBA{R: 220, G: 180, B: 60, A: 255})
		}
	}
	var pbuf bytes.Buffer
	if err := png.Encode(&pbuf, bigPng); err != nil {
		t.Fatal(err)
	}
	resized := downscaleOversized(pbuf.Bytes(), 300)
	dec, format, err := image.Decode(bytes.NewReader(resized))
	if err != nil || format != "png" {
		t.Fatalf("png decode failed: format=%s err=%v", format, err)
	}
	if dec.Bounds().Dy() != 600 {
		t.Fatalf("png height=%d want 600", dec.Bounds().Dy())
	}
	// 右半侧应保持全透明
	_, _, _, aRight := dec.At(dec.Bounds().Dx()-5, dec.Bounds().Dy()/2).RGBA()
	if aRight != 0 {
		t.Fatalf("expected transparent right half, got alpha=%d", aRight)
	}
}
