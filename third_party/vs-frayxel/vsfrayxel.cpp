// vsfrayxel.cpp — VapourSynth v4 plugin wrapping Frayxel D3D11 realtime SDK (v0.8.1, ABI V2).
//
// Exports fxfg.Interpolate(clip, multi=2, mode=0, gpu=-1)
//   clip: constant-format, constant-size RGB24 (8-bit planar RGB)
//   multi: 2..4 integer multiplier
//   mode: 0 = Standard (FXRT_STANDARD, full-res flow), 1 = Performance (FXRT_PERFORMANCE + FXRT_HALF_FLOW), 2 = Balanced (FXRT_BALANCED, full-res flow + SDR UNORM8 luma)
//   gpu: DXGI adapter index (>=0) or -1 for default hardware adapter

#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>
#include <d3d11.h>
#include <dxgi1_2.h>
#include <wrl/client.h>

#include <algorithm>
#include <array>
#include <cstdint>
#include <cstring>
#include <emmintrin.h>
#include <limits>
#include <numeric>
#include <string>
#include <vector>

#include "VapourSynth4.h"
#include "frayxel_rt_d3d11.h"

using Microsoft::WRL::ComPtr;

namespace {

HMODULE load_sibling_frayxel_dll(std::string& err_out) {
    HMODULE self_mod = nullptr;
    if (!GetModuleHandleExW(
            GET_MODULE_HANDLE_EX_FLAG_FROM_ADDRESS | GET_MODULE_HANDLE_EX_FLAG_UNCHANGED_REFCOUNT,
            reinterpret_cast<LPCWSTR>(&load_sibling_frayxel_dll),
            &self_mod)) {
        err_out = "GetModuleHandleExW failed for vsfrayxel.dll";
        return nullptr;
    }
    wchar_t path_buf[32768];
    const DWORD len = GetModuleFileNameW(self_mod, path_buf, 32768);
    if (len == 0 || len >= 32768) {
        err_out = "GetModuleFileNameW failed for vsfrayxel.dll";
        return nullptr;
    }
    std::wstring dll_path(path_buf, len);
    const size_t slash = dll_path.find_last_of(L"\\/");
    if (slash == std::wstring::npos) {
        err_out = "Invalid module path for vsfrayxel.dll";
        return nullptr;
    }
    dll_path.resize(slash + 1);
    dll_path += L"frayxel_gpu.dll";

    HMODULE mod = LoadLibraryExW(
        dll_path.c_str(),
        nullptr,
        LOAD_LIBRARY_SEARCH_DLL_LOAD_DIR | LOAD_LIBRARY_SEARCH_SYSTEM32);
    if (!mod) {
        err_out = "Failed to load frayxel_gpu.dll (error " + std::to_string(GetLastError()) + ")";
    }
    return mod;
}

void pack_rgb24_to_rgba8(const VSFrame* frame, int w, int h, const VSAPI* vsapi, std::vector<uint32_t>& dst) {
    const uint8_t* r_ptr = vsapi->getReadPtr(frame, 0);
    const uint8_t* g_ptr = vsapi->getReadPtr(frame, 1);
    const uint8_t* b_ptr = vsapi->getReadPtr(frame, 2);
    const ptrdiff_t r_stride = vsapi->getStride(frame, 0);
    const ptrdiff_t g_stride = vsapi->getStride(frame, 1);
    const ptrdiff_t b_stride = vsapi->getStride(frame, 2);

    const __m128i alpha = _mm_set1_epi8(static_cast<char>(0xFF));
    uint32_t* out = dst.data();
    for (int y = 0; y < h; ++y) {
        const uint8_t* rr = r_ptr + static_cast<ptrdiff_t>(y) * r_stride;
        const uint8_t* gg = g_ptr + static_cast<ptrdiff_t>(y) * g_stride;
        const uint8_t* bb = b_ptr + static_cast<ptrdiff_t>(y) * b_stride;
        uint32_t* row = out + static_cast<size_t>(y) * static_cast<size_t>(w);
        int x = 0;
        for (; x + 16 <= w; x += 16) {
            const __m128i r = _mm_loadu_si128(reinterpret_cast<const __m128i*>(rr + x));
            const __m128i g = _mm_loadu_si128(reinterpret_cast<const __m128i*>(gg + x));
            const __m128i b = _mm_loadu_si128(reinterpret_cast<const __m128i*>(bb + x));
            const __m128i rg_lo = _mm_unpacklo_epi8(r, g);
            const __m128i rg_hi = _mm_unpackhi_epi8(r, g);
            const __m128i ba_lo = _mm_unpacklo_epi8(b, alpha);
            const __m128i ba_hi = _mm_unpackhi_epi8(b, alpha);
            _mm_storeu_si128(reinterpret_cast<__m128i*>(row + x), _mm_unpacklo_epi16(rg_lo, ba_lo));
            _mm_storeu_si128(reinterpret_cast<__m128i*>(row + x + 4), _mm_unpackhi_epi16(rg_lo, ba_lo));
            _mm_storeu_si128(reinterpret_cast<__m128i*>(row + x + 8), _mm_unpacklo_epi16(rg_hi, ba_hi));
            _mm_storeu_si128(reinterpret_cast<__m128i*>(row + x + 12), _mm_unpackhi_epi16(rg_hi, ba_hi));
        }
        for (; x < w; ++x) {
            row[x] = static_cast<uint32_t>(rr[x]) |
                     (static_cast<uint32_t>(gg[x]) << 8) |
                     (static_cast<uint32_t>(bb[x]) << 16) |
                     0xFF000000u;
        }
    }
}

void unpack_rgba8_to_rgb24(const uint8_t* src, UINT row_pitch, int w, int h, VSFrame* dst, const VSAPI* vsapi) {
    uint8_t* r_ptr = vsapi->getWritePtr(dst, 0);
    uint8_t* g_ptr = vsapi->getWritePtr(dst, 1);
    uint8_t* b_ptr = vsapi->getWritePtr(dst, 2);
    const ptrdiff_t r_stride = vsapi->getStride(dst, 0);
    const ptrdiff_t g_stride = vsapi->getStride(dst, 1);
    const ptrdiff_t b_stride = vsapi->getStride(dst, 2);

    const __m128i mask = _mm_set1_epi32(0xFF);
    for (int y = 0; y < h; ++y) {
        const uint32_t* row = reinterpret_cast<const uint32_t*>(src + static_cast<size_t>(y) * row_pitch);
        uint8_t* rr = r_ptr + static_cast<ptrdiff_t>(y) * r_stride;
        uint8_t* gg = g_ptr + static_cast<ptrdiff_t>(y) * g_stride;
        uint8_t* bb = b_ptr + static_cast<ptrdiff_t>(y) * b_stride;
        int x = 0;
        for (; x + 16 <= w; x += 16) {
            const __m128i p0 = _mm_loadu_si128(reinterpret_cast<const __m128i*>(row + x));
            const __m128i p1 = _mm_loadu_si128(reinterpret_cast<const __m128i*>(row + x + 4));
            const __m128i p2 = _mm_loadu_si128(reinterpret_cast<const __m128i*>(row + x + 8));
            const __m128i p3 = _mm_loadu_si128(reinterpret_cast<const __m128i*>(row + x + 12));
            const __m128i r01 = _mm_packs_epi32(_mm_and_si128(p0, mask), _mm_and_si128(p1, mask));
            const __m128i r23 = _mm_packs_epi32(_mm_and_si128(p2, mask), _mm_and_si128(p3, mask));
            const __m128i g01 = _mm_packs_epi32(_mm_and_si128(_mm_srli_epi32(p0, 8), mask), _mm_and_si128(_mm_srli_epi32(p1, 8), mask));
            const __m128i g23 = _mm_packs_epi32(_mm_and_si128(_mm_srli_epi32(p2, 8), mask), _mm_and_si128(_mm_srli_epi32(p3, 8), mask));
            const __m128i b01 = _mm_packs_epi32(_mm_and_si128(_mm_srli_epi32(p0, 16), mask), _mm_and_si128(_mm_srli_epi32(p1, 16), mask));
            const __m128i b23 = _mm_packs_epi32(_mm_and_si128(_mm_srli_epi32(p2, 16), mask), _mm_and_si128(_mm_srli_epi32(p3, 16), mask));
            _mm_storeu_si128(reinterpret_cast<__m128i*>(rr + x), _mm_packus_epi16(r01, r23));
            _mm_storeu_si128(reinterpret_cast<__m128i*>(gg + x), _mm_packus_epi16(g01, g23));
            _mm_storeu_si128(reinterpret_cast<__m128i*>(bb + x), _mm_packus_epi16(b01, b23));
        }
        for (; x < w; ++x) {
            const uint32_t px = row[x];
            rr[x] = static_cast<uint8_t>(px & 0xFFu);
            gg[x] = static_cast<uint8_t>((px >> 8) & 0xFFu);
            bb[x] = static_cast<uint8_t>((px >> 16) & 0xFFu);
        }
    }
}

struct FrayxelData {
    VSNode* node = nullptr;
    VSVideoInfo vi_in{};
    VSVideoInfo vi_out{};
    int multi = 2;
    int mode = 0;

    HMODULE dll = nullptr;
    FxRtApi11 api{};
    FxRtStream11* stream = nullptr;

    ComPtr<ID3D11Device> device;
    ComPtr<ID3D11DeviceContext> ctx;
    ComPtr<ID3D11Texture2D> input_tex;
    ComPtr<ID3D11ShaderResourceView> input_srv;
    std::array<ComPtr<ID3D11Texture2D>, FX_MAX_OUTPUTS> out_tex;
    std::array<ComPtr<ID3D11UnorderedAccessView>, FX_MAX_OUTPUTS> out_uav;
    std::array<ComPtr<ID3D11Texture2D>, FX_MAX_OUTPUTS> staging_tex;

    std::vector<uint32_t> pack_buf;

    // Frame state (serialized by fmFrameState)
    struct PairCacheEntry {
        int pair_a = -1;
        uint64_t last_use = 0;
        std::array<const VSFrame*, FX_MAX_OUTPUTS> mids{};
    };
    int last_submitted_src = -1;
    uint64_t frame_seq = 0;
    uint64_t cache_tick = 0;
    size_t max_cached_pairs = 6;
    bool device_dead = false;
    std::vector<PairCacheEntry> pair_cache;

    void release_cached_mids(const VSAPI* vsapi) {
        for (PairCacheEntry& entry : pair_cache) {
            for (const VSFrame*& f : entry.mids) {
                if (f) {
                    vsapi->freeFrame(f);
                    f = nullptr;
                }
            }
        }
        pair_cache.clear();
    }

    const VSFrame* lookup_cached_mid(int src_a, int mid_idx, const VSAPI* vsapi) {
        for (PairCacheEntry& entry : pair_cache) {
            if (entry.pair_a == src_a) {
                entry.last_use = ++cache_tick;
                if (entry.mids[mid_idx]) {
                    return vsapi->addFrameRef(entry.mids[mid_idx]);
                }
                return nullptr;
            }
        }
        return nullptr;
    }

    void store_cached_pair(int src_a, const std::array<const VSFrame*, FX_MAX_OUTPUTS>& mids, const VSAPI* vsapi) {
        PairCacheEntry* slot = nullptr;
        for (PairCacheEntry& entry : pair_cache) {
            if (entry.pair_a == src_a) {
                slot = &entry;
                break;
            }
        }
        if (slot) {
            for (const VSFrame*& f : slot->mids) {
                if (f) {
                    vsapi->freeFrame(f);
                    f = nullptr;
                }
            }
        } else if (pair_cache.size() >= max_cached_pairs) {
            slot = &pair_cache[0];
            for (size_t i = 1; i < pair_cache.size(); ++i) {
                if (pair_cache[i].last_use < slot->last_use) {
                    slot = &pair_cache[i];
                }
            }
            for (const VSFrame*& f : slot->mids) {
                if (f) {
                    vsapi->freeFrame(f);
                    f = nullptr;
                }
            }
        } else {
            pair_cache.emplace_back();
            slot = &pair_cache.back();
        }
        slot->pair_a = src_a;
        slot->last_use = ++cache_tick;
        slot->mids = mids;
    }

    ~FrayxelData() {
        if (stream && api.destroy) {
            api.destroy(stream);
            stream = nullptr;
        }
        for (auto& t : staging_tex) t.Reset();
        for (auto& u : out_uav) u.Reset();
        for (auto& t : out_tex) t.Reset();
        input_srv.Reset();
        input_tex.Reset();
        ctx.Reset();
        device.Reset();
        if (dll) {
            FreeLibrary(dll);
            dll = nullptr;
        }
    }
};

void VS_CC frayxel_free(void* instance_data, VSCore*, const VSAPI* vsapi) {
    auto* d = static_cast<FrayxelData*>(instance_data);
    if (!d) return;
    d->release_cached_mids(vsapi);
    if (d->node) {
        vsapi->freeNode(d->node);
        d->node = nullptr;
    }
    delete d;
}

void scale_frame_duration(VSMap* props, int multi, const VSAPI* vsapi) {
    if (!props || multi <= 1) return;
    int err_n = 0;
    int err_d = 0;
    const int64_t num = vsapi->mapGetInt(props, "_DurationNum", 0, &err_n);
    const int64_t den = vsapi->mapGetInt(props, "_DurationDen", 0, &err_d);
    if (err_n || err_d || num <= 0 || den <= 0) return;

    const int64_t m = static_cast<int64_t>(multi);
    const int64_t g1 = std::gcd(num, m);
    int64_t new_num = num / g1;
    const int64_t mul_den = m / g1;
    if (den > (std::numeric_limits<int64_t>::max)() / mul_den) return;
    int64_t new_den = den * mul_den;
    const int64_t g2 = std::gcd(new_num, new_den);
    if (g2 > 1) {
        new_num /= g2;
        new_den /= g2;
    }
    vsapi->mapSetInt(props, "_DurationNum", new_num, maReplace);
    vsapi->mapSetInt(props, "_DurationDen", new_den, maReplace);
}

VSFrame* clone_frame_scaled_duration(
    const VSFrame* src,
    int multi,
    const VSVideoInfo& vi,
    bool clear_scene_props,
    VSCore* core,
    const VSAPI* vsapi) {
    const VSFrame* plane_src[3] = {src, src, src};
    const int planes[3] = {0, 1, 2};
    VSFrame* dst = vsapi->newVideoFrame2(&vi.format, vi.width, vi.height, plane_src, planes, src, core);
    if (VSMap* props = vsapi->getFramePropertiesRW(dst)) {
        scale_frame_duration(props, multi, vsapi);
        if (clear_scene_props) {
            vsapi->mapDeleteKey(props, "_SceneChangeNext");
            vsapi->mapDeleteKey(props, "_SceneChangePrev");
        }
    }
    return dst;
}

const VSFrame* VS_CC frayxel_get_frame(
    int n,
    int activation_reason,
    void* instance_data,
    void**,
    VSFrameContext* frame_ctx,
    VSCore* core,
    const VSAPI* vsapi) {
    auto* d = static_cast<FrayxelData*>(instance_data);
    const int src_a = n / d->multi;
    const int phase = n % d->multi;
    const int src_b = (d->vi_in.numFrames > 0 && src_a + 1 >= d->vi_in.numFrames)
                          ? src_a
                          : (src_a + 1);

    if (activation_reason == arInitial) {
        vsapi->requestFrameFilter(src_a, d->node, frame_ctx);
        if (phase != 0 && src_b != src_a) {
            vsapi->requestFrameFilter(src_b, d->node, frame_ctx);
        }
        return nullptr;
    }

    if (activation_reason != arAllFramesReady) {
        return nullptr;
    }

    if (phase == 0 || src_b == src_a) {
        const VSFrame* frame_a = vsapi->getFrameFilter(src_a, d->node, frame_ctx);
        if (!frame_a) return nullptr;
        VSFrame* out = clone_frame_scaled_duration(frame_a, d->multi, d->vi_in, false, core, vsapi);
        vsapi->freeFrame(frame_a);
        return out;
    }

    const VSFrame* frame_a = vsapi->getFrameFilter(src_a, d->node, frame_ctx);
    const VSFrame* frame_b = vsapi->getFrameFilter(src_b, d->node, frame_ctx);
    if (!frame_a || !frame_b) {
        if (frame_b) vsapi->freeFrame(frame_b);
        if (!frame_a) return nullptr;
        VSFrame* fallback = clone_frame_scaled_duration(frame_a, d->multi, d->vi_in, true, core, vsapi);
        vsapi->freeFrame(frame_a);
        return fallback;
    }

    const int mid_idx = phase - 1;
    if (const VSFrame* hit = d->lookup_cached_mid(src_a, mid_idx, vsapi)) {
        vsapi->freeFrame(frame_a);
        vsapi->freeFrame(frame_b);
        return hit;
    }

    if (d->device_dead || !d->stream) {
        VSFrame* fallback = clone_frame_scaled_duration(frame_a, d->multi, d->vi_in, true, core, vsapi);
        vsapi->freeFrame(frame_a);
        vsapi->freeFrame(frame_b);
        return fallback;
    }

    const int w = d->vi_in.width;
    const int h = d->vi_in.height;
    const UINT row_bytes = static_cast<UINT>(w) * 4u;
    const int count = d->multi - 1;

    // Warm up history with frame A on first frame or after seek.
    if (d->last_submitted_src != src_a) {
        pack_rgb24_to_rgba8(frame_a, w, h, vsapi, d->pack_buf);
        d->ctx->UpdateSubresource(d->input_tex.Get(), 0, nullptr, d->pack_buf.data(), row_bytes, 0);

        FxRtInput11 in_a{};
        in_a.structSize = sizeof(in_a);
        in_a.flags = FXRT_RESET_BEFORE;
        in_a.multiplier = static_cast<uint32_t>(d->multi);
        in_a.outputMask = 0;
        in_a.frameId = ++d->frame_seq;
        in_a.timestampNs = 0;
        in_a.current = d->input_srv.Get();
        FxRtResult11 res_a{};
        res_a.structSize = sizeof(res_a);
        const int32_t rc_a = d->api.submit(d->stream, &in_a, &res_a);
        if (rc_a < 0) {
            if (rc_a == FXRT_DEVICE_LOST) d->device_dead = true;
            VSFrame* fallback = clone_frame_scaled_duration(frame_a, d->multi, d->vi_in, true, core, vsapi);
            vsapi->freeFrame(frame_a);
            vsapi->freeFrame(frame_b);
            return fallback;
        }
        d->last_submitted_src = src_a;
    }

    // Submit frame B and generate all intermediate frames for pair (src_a, src_b).
    pack_rgb24_to_rgba8(frame_b, w, h, vsapi, d->pack_buf);
    d->ctx->UpdateSubresource(d->input_tex.Get(), 0, nullptr, d->pack_buf.data(), row_bytes, 0);

    FxRtInput11 in_b{};
    in_b.structSize = sizeof(in_b);
    in_b.flags = 0;
    in_b.multiplier = static_cast<uint32_t>(d->multi);
    in_b.outputMask = (1u << count) - 1u;
    in_b.frameId = ++d->frame_seq;
    in_b.timestampNs = 0;
    in_b.current = d->input_srv.Get();
    for (int i = 0; i < count; ++i) {
        in_b.outputs[i] = d->out_uav[i].Get();
    }
    FxRtResult11 res_b{};
    res_b.structSize = sizeof(res_b);
    const int32_t rc_b = d->api.submit(d->stream, &in_b, &res_b);
    d->last_submitted_src = src_b;

    if (rc_b < 0) {
        if (rc_b == FXRT_DEVICE_LOST) d->device_dead = true;
        VSFrame* fallback = clone_frame_scaled_duration(frame_a, d->multi, d->vi_in, true, core, vsapi);
        vsapi->freeFrame(frame_a);
        vsapi->freeFrame(frame_b);
        return fallback;
    }

    // Issue all GPU->staging copies first so the driver can pipeline the readback.
    for (int i = 0; i < count; ++i) {
        if (res_b.validMask & (1u << i)) {
            d->ctx->CopyResource(d->staging_tex[i].Get(), d->out_tex[i].Get());
        }
    }

    std::array<const VSFrame*, FX_MAX_OUTPUTS> mids{};
    for (int i = 0; i < count; ++i) {
        if (!(res_b.validMask & (1u << i))) {
            mids[i] = clone_frame_scaled_duration(frame_a, d->multi, d->vi_in, true, core, vsapi);
            continue;
        }
        D3D11_MAPPED_SUBRESOURCE mapped{};
        const HRESULT hr = d->ctx->Map(d->staging_tex[i].Get(), 0, D3D11_MAP_READ, 0, &mapped);
        if (FAILED(hr) || !mapped.pData) {
            if (hr == DXGI_ERROR_DEVICE_REMOVED || hr == DXGI_ERROR_DEVICE_RESET) {
                d->device_dead = true;
            }
            mids[i] = clone_frame_scaled_duration(frame_a, d->multi, d->vi_in, true, core, vsapi);
            continue;
        }
        VSFrame* dst = vsapi->newVideoFrame(&d->vi_in.format, w, h, frame_a, core);
        unpack_rgba8_to_rgb24(static_cast<const uint8_t*>(mapped.pData), mapped.RowPitch, w, h, dst, vsapi);
        d->ctx->Unmap(d->staging_tex[i].Get(), 0);
        if (VSMap* props = vsapi->getFramePropertiesRW(dst)) {
            scale_frame_duration(props, d->multi, vsapi);
            vsapi->mapDeleteKey(props, "_SceneChangeNext");
            vsapi->mapDeleteKey(props, "_SceneChangePrev");
        }
        mids[i] = dst;
    }

    const VSFrame* out = mids[mid_idx]
                             ? vsapi->addFrameRef(mids[mid_idx])
                             : clone_frame_scaled_duration(frame_a, d->multi, d->vi_in, true, core, vsapi);
    d->store_cached_pair(src_a, mids, vsapi);
    vsapi->freeFrame(frame_a);
    vsapi->freeFrame(frame_b);
    return out;
}

void VS_CC frayxel_create(const VSMap* in, VSMap* out, void*, VSCore* core, const VSAPI* vsapi) {
    int err = 0;
    VSNode* node = vsapi->mapGetNode(in, "clip", 0, &err);
    if (err || !node) {
        vsapi->mapSetError(out, "fxfg.Interpolate: missing clip");
        return;
    }

    const VSVideoInfo* vi_in = vsapi->getVideoInfo(node);
    if (!vi_in ||
        vi_in->width <= 0 || vi_in->height <= 0 ||
        vi_in->format.colorFamily != cfRGB ||
        vi_in->format.sampleType != stInteger ||
        vi_in->format.bitsPerSample != 8) {
        vsapi->freeNode(node);
        vsapi->mapSetError(out, "fxfg.Interpolate: only constant-format, constant-size RGB24 is supported");
        return;
    }

    int multi = vsapi->mapGetIntSaturated(in, "multi", 0, &err);
    if (err) multi = 2;
    if (multi < 2 || multi > 4) {
        vsapi->freeNode(node);
        vsapi->mapSetError(out, "fxfg.Interpolate: multi must be 2, 3, or 4");
        return;
    }

    int mode = vsapi->mapGetIntSaturated(in, "mode", 0, &err);
    if (err) mode = 0;
    if (mode != 0 && mode != 1 && mode != 2) {
        vsapi->freeNode(node);
        vsapi->mapSetError(out, "fxfg.Interpolate: mode must be 0 (standard), 1 (performance), or 2 (balanced)");
        return;
    }

    int gpu = vsapi->mapGetIntSaturated(in, "gpu", 0, &err);
    if (err) gpu = -1;

    auto* d = new FrayxelData();
    d->node = node;
    d->vi_in = *vi_in;
    d->vi_out = *vi_in;
    d->multi = multi;
    d->mode = mode;
    // 仅保留当前与上一帧对（覆盖顺序播放与相邻回退/乱序），4K 下可省 200~390 MB 内存
    d->max_cached_pairs = 2;

    if (d->vi_out.numFrames > 0) {
        const int64_t scaled = static_cast<int64_t>(d->vi_out.numFrames) * static_cast<int64_t>(multi);
        d->vi_out.numFrames = static_cast<int>(std::min<int64_t>(scaled, (std::numeric_limits<int>::max)()));
    }
    if (d->vi_out.fpsNum > 0 && d->vi_out.fpsDen > 0) {
        int64_t num = d->vi_out.fpsNum * multi;
        int64_t den = d->vi_out.fpsDen;
        const int64_t g = std::gcd(num, den);
        if (g > 1) {
            num /= g;
            den /= g;
        }
        d->vi_out.fpsNum = num;
        d->vi_out.fpsDen = den;
    }

    std::string load_err;
    d->dll = load_sibling_frayxel_dll(load_err);
    if (!d->dll) {
        frayxel_free(d, core, vsapi);
        vsapi->mapSetError(out, ("fxfg.Interpolate: " + load_err).c_str());
        return;
    }

    auto get_api = reinterpret_cast<FxRtGetApi11Fn>(GetProcAddress(d->dll, "fxGetRealtimeApiD3D11"));
    d->api.structSize = sizeof(d->api);
    if (!get_api ||
        get_api(FXRT_ABI_V2, &d->api) != FXRT_OK ||
        d->api.abiVersion != FXRT_ABI_V2 ||
        d->api.structSize < sizeof(d->api) ||
        !d->api.getCaps || !d->api.create || !d->api.queryFormat ||
        !d->api.submit || !d->api.reset || !d->api.destroy || !d->api.lastError) {
        frayxel_free(d, core, vsapi);
        vsapi->mapSetError(out, "fxfg.Interpolate: incompatible frayxel_gpu.dll ABI (expected V2)");
        return;
    }

    // Create D3D11 device WITHOUT D3D11_CREATE_DEVICE_SINGLETHREADED (Frayxel uses deferred contexts).
    ComPtr<IDXGIAdapter1> adapter;
    if (gpu >= 0) {
        ComPtr<IDXGIFactory1> factory;
        if (SUCCEEDED(CreateDXGIFactory1(IID_PPV_ARGS(&factory)))) {
            ComPtr<IDXGIAdapter1> cand;
            if (SUCCEEDED(factory->EnumAdapters1(static_cast<UINT>(gpu), &cand))) {
                DXGI_ADAPTER_DESC1 desc{};
                if (SUCCEEDED(cand->GetDesc1(&desc)) && !(desc.Flags & DXGI_ADAPTER_FLAG_SOFTWARE)) {
                    adapter = cand;
                }
            }
        }
    }

    const D3D_FEATURE_LEVEL levels[] = {D3D_FEATURE_LEVEL_11_1, D3D_FEATURE_LEVEL_11_0};
    HRESULT hr = E_FAIL;
    if (adapter) {
        hr = D3D11CreateDevice(
            adapter.Get(),
            D3D_DRIVER_TYPE_UNKNOWN,
            nullptr,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            levels,
            2,
            D3D11_SDK_VERSION,
            &d->device,
            nullptr,
            &d->ctx);
    }
    if (FAILED(hr)) {
        hr = D3D11CreateDevice(
            nullptr,
            D3D_DRIVER_TYPE_HARDWARE,
            nullptr,
            D3D11_CREATE_DEVICE_BGRA_SUPPORT,
            levels,
            2,
            D3D11_SDK_VERSION,
            &d->device,
            nullptr,
            &d->ctx);
    }
    if (FAILED(hr) || !d->device || !d->ctx) {
        frayxel_free(d, core, vsapi);
        vsapi->mapSetError(out, "fxfg.Interpolate: D3D11CreateDevice failed");
        return;
    }

    FxRtCaps11 caps{};
    caps.structSize = sizeof(caps);
    if (d->api.getCaps(d->device.Get(), &caps) != FXRT_OK || !(caps.flags & FXRT_CAP_FLOW)) {
        const char* msg = d->api.lastError ? d->api.lastError() : "device lacks FXRT_CAP_FLOW";
        frayxel_free(d, core, vsapi);
        vsapi->mapSetError(out, (std::string("fxfg.Interpolate: ") + (msg ? msg : "unsupported")).c_str());
        return;
    }

    FxRtConfig11 cfg{};
    cfg.structSize = sizeof(cfg);
    cfg.algorithm = FXRT_FLOW;
    cfg.shaderVariant = (mode == 1) ? FXRT_PERFORMANCE : (mode == 2 ? FXRT_BALANCED : FXRT_STANDARD);
    cfg.options = (mode == 1) ? FXRT_HALF_FLOW : 0u;
    if (d->api.create(d->device.Get(), &cfg, &d->stream) != FXRT_OK || !d->stream) {
        const char* msg = d->api.lastError ? d->api.lastError() : "create failed";
        frayxel_free(d, core, vsapi);
        vsapi->mapSetError(out, (std::string("fxfg.Interpolate: ") + (msg ? msg : "create failed")).c_str());
        return;
    }

    uint32_t fmt_flags = 0;
    if (d->api.queryFormat(d->stream, DXGI_FORMAT_R8G8B8A8_UNORM, &fmt_flags) != FXRT_OK ||
        (fmt_flags & (FX_SDR_INPUT | FX_SDR_OUTPUT)) != (FX_SDR_INPUT | FX_SDR_OUTPUT)) {
        frayxel_free(d, core, vsapi);
        vsapi->mapSetError(out, "fxfg.Interpolate: device does not support RGBA8 SDR input/output");
        return;
    }

    D3D11_TEXTURE2D_DESC desc{};
    desc.Width = static_cast<UINT>(d->vi_in.width);
    desc.Height = static_cast<UINT>(d->vi_in.height);
    desc.MipLevels = 1;
    desc.ArraySize = 1;
    desc.SampleDesc.Count = 1;
    desc.Format = DXGI_FORMAT_R8G8B8A8_UNORM;
    desc.Usage = D3D11_USAGE_DEFAULT;
    desc.BindFlags = D3D11_BIND_SHADER_RESOURCE;

    if (FAILED(d->device->CreateTexture2D(&desc, nullptr, &d->input_tex)) ||
        FAILED(d->device->CreateShaderResourceView(d->input_tex.Get(), nullptr, &d->input_srv))) {
        frayxel_free(d, core, vsapi);
        vsapi->mapSetError(out, "fxfg.Interpolate: failed to create D3D11 input texture");
        return;
    }

    const int count = multi - 1;
    for (int i = 0; i < count; ++i) {
        D3D11_TEXTURE2D_DESC out_desc = desc;
        out_desc.BindFlags = D3D11_BIND_UNORDERED_ACCESS;
        if (FAILED(d->device->CreateTexture2D(&out_desc, nullptr, &d->out_tex[i])) ||
            FAILED(d->device->CreateUnorderedAccessView(d->out_tex[i].Get(), nullptr, &d->out_uav[i]))) {
            frayxel_free(d, core, vsapi);
            vsapi->mapSetError(out, "fxfg.Interpolate: failed to create D3D11 output texture");
            return;
        }

        D3D11_TEXTURE2D_DESC st_desc = desc;
        st_desc.BindFlags = 0;
        st_desc.Usage = D3D11_USAGE_STAGING;
        st_desc.CPUAccessFlags = D3D11_CPU_ACCESS_READ;
        if (FAILED(d->device->CreateTexture2D(&st_desc, nullptr, &d->staging_tex[i]))) {
            frayxel_free(d, core, vsapi);
            vsapi->mapSetError(out, "fxfg.Interpolate: failed to create D3D11 staging texture");
            return;
        }
    }

    d->pack_buf.resize(static_cast<size_t>(d->vi_in.width) * static_cast<size_t>(d->vi_in.height));

    VSFilterDependency deps[] = {{d->node, rpGeneral}};
    vsapi->createVideoFilter(
        out,
        "Interpolate",
        &d->vi_out,
        frayxel_get_frame,
        frayxel_free,
        fmFrameState,
        deps,
        1,
        d,
        core);
}

} // namespace

VS_EXTERNAL_API(void) VapourSynthPluginInit2(VSPlugin* plugin, const VSPLUGINAPI* vspapi) {
    vspapi->configPlugin(
        "xyz.linplayer.fxfg",
        "fxfg",
        "Frayxel D3D11 Frame Generation",
        VS_MAKE_VERSION(1, 0),
        VAPOURSYNTH_API_VERSION,
        0,
        plugin);
    vspapi->registerFunction(
        "Interpolate",
        "clip:vnode;multi:int:opt;mode:int:opt;gpu:int:opt;",
        "clip:vnode;",
        frayxel_create,
        nullptr,
        plugin);
}
