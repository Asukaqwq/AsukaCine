// vsfrayxel.cpp — VapourSynth v4 plugin wrapping Frayxel D3D11 realtime SDK (v0.7.0-dev13).
//
// Exports fxfg.Interpolate(clip, multi=2, mode=0, gpu=-1)
//   clip: constant-format, constant-size RGB24 (8-bit planar RGB)
//   multi: 2..4 integer multiplier
//   mode: 0 = Standard (FXRT_STANDARD, full-res flow), 1 = Performance (FXRT_PERFORMANCE + FXRT_HALF_FLOW)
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

    uint32_t* out = dst.data();
    for (int y = 0; y < h; ++y) {
        const uint8_t* rr = r_ptr + static_cast<ptrdiff_t>(y) * r_stride;
        const uint8_t* gg = g_ptr + static_cast<ptrdiff_t>(y) * g_stride;
        const uint8_t* bb = b_ptr + static_cast<ptrdiff_t>(y) * b_stride;
        uint32_t* row = out + static_cast<size_t>(y) * static_cast<size_t>(w);
        for (int x = 0; x < w; ++x) {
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

    for (int y = 0; y < h; ++y) {
        const uint32_t* row = reinterpret_cast<const uint32_t*>(src + static_cast<size_t>(y) * row_pitch);
        uint8_t* rr = r_ptr + static_cast<ptrdiff_t>(y) * r_stride;
        uint8_t* gg = g_ptr + static_cast<ptrdiff_t>(y) * g_stride;
        uint8_t* bb = b_ptr + static_cast<ptrdiff_t>(y) * b_stride;
        for (int x = 0; x < w; ++x) {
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
    std::array<ComPtr<ID3D11Texture2D>, FXRT_SLOT_COUNT> out_tex;
    std::array<ComPtr<ID3D11UnorderedAccessView>, FXRT_SLOT_COUNT> out_uav;
    std::array<ComPtr<ID3D11Texture2D>, FXRT_SLOT_COUNT> staging_tex;

    std::vector<uint32_t> pack_buf;

    // Frame state (serialized by fmFrameState)
    int last_submitted_src = -1;
    int cached_pair_a = -1;
    uint64_t frame_seq = 0;
    bool device_dead = false;
    std::array<const VSFrame*, FXRT_SLOT_COUNT> cached_mids{};

    void release_cached_mids(const VSAPI* vsapi) {
        for (const VSFrame*& f : cached_mids) {
            if (f) {
                vsapi->freeFrame(f);
                f = nullptr;
            }
        }
        cached_pair_a = -1;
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
        return vsapi->getFrameFilter(src_a, d->node, frame_ctx);
    }

    const VSFrame* frame_a = vsapi->getFrameFilter(src_a, d->node, frame_ctx);
    const VSFrame* frame_b = vsapi->getFrameFilter(src_b, d->node, frame_ctx);
    if (!frame_a || !frame_b) {
        if (frame_b) vsapi->freeFrame(frame_b);
        return frame_a;
    }

    const int mid_idx = phase - 1;
    if (d->cached_pair_a == src_a && d->cached_mids[mid_idx]) {
        vsapi->freeFrame(frame_a);
        vsapi->freeFrame(frame_b);
        return vsapi->addFrameRef(d->cached_mids[mid_idx]);
    }

    if (d->device_dead || !d->stream) {
        vsapi->freeFrame(frame_b);
        return frame_a;
    }

    d->release_cached_mids(vsapi);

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
            vsapi->freeFrame(frame_b);
            return frame_a;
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
        vsapi->freeFrame(frame_b);
        return frame_a;
    }

    // Issue all GPU->staging copies first so the driver can pipeline the readback.
    for (int i = 0; i < count; ++i) {
        if (res_b.validMask & (1u << i)) {
            d->ctx->CopyResource(d->staging_tex[i].Get(), d->out_tex[i].Get());
        }
    }

    for (int i = 0; i < count; ++i) {
        if (!(res_b.validMask & (1u << i))) {
            d->cached_mids[i] = vsapi->addFrameRef(frame_a);
            continue;
        }
        D3D11_MAPPED_SUBRESOURCE mapped{};
        const HRESULT hr = d->ctx->Map(d->staging_tex[i].Get(), 0, D3D11_MAP_READ, 0, &mapped);
        if (FAILED(hr) || !mapped.pData) {
            if (hr == DXGI_ERROR_DEVICE_REMOVED || hr == DXGI_ERROR_DEVICE_RESET) {
                d->device_dead = true;
            }
            d->cached_mids[i] = vsapi->addFrameRef(frame_a);
            continue;
        }
        VSFrame* dst = vsapi->newVideoFrame(&d->vi_in.format, w, h, frame_a, core);
        unpack_rgba8_to_rgb24(static_cast<const uint8_t*>(mapped.pData), mapped.RowPitch, w, h, dst, vsapi);
        d->ctx->Unmap(d->staging_tex[i].Get(), 0);
        if (VSMap* props = vsapi->getFramePropertiesRW(dst)) {
            vsapi->mapDeleteKey(props, "_SceneChangeNext");
            vsapi->mapDeleteKey(props, "_SceneChangePrev");
        }
        d->cached_mids[i] = dst;
    }
    d->cached_pair_a = src_a;

    const VSFrame* out = d->cached_mids[mid_idx]
                             ? vsapi->addFrameRef(d->cached_mids[mid_idx])
                             : vsapi->addFrameRef(frame_a);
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
    if (mode != 0 && mode != 1) {
        vsapi->freeNode(node);
        vsapi->mapSetError(out, "fxfg.Interpolate: mode must be 0 (standard) or 1 (performance)");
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

    if (d->vi_out.numFrames > 0) {
        d->vi_out.numFrames *= multi;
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
        get_api(FXRT_ABI_V1, &d->api) != FXRT_OK ||
        d->api.abiVersion != FXRT_ABI_V1 ||
        d->api.structSize < sizeof(d->api) ||
        !d->api.getCaps || !d->api.create || !d->api.queryFormat ||
        !d->api.submit || !d->api.reset || !d->api.destroy || !d->api.lastError) {
        frayxel_free(d, core, vsapi);
        vsapi->mapSetError(out, "fxfg.Interpolate: incompatible frayxel_gpu.dll ABI");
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
    cfg.shaderVariant = (mode == 1) ? FXRT_PERFORMANCE : FXRT_STANDARD;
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
