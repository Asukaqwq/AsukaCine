// smoke_test.cpp — End-to-end test loading real LinPlayer runtime-1\VSScript.dll + vsfrayxel.dll.
#define WIN32_LEAN_AND_MEAN
#define NOMINMAX
#include <windows.h>

#include <chrono>
#include <cmath>
#include <cstdint>
#include <cstdio>
#include <cstdlib>
#include <string>
#include <vector>

#include "VapourSynth4.h"
#include "VSScript4.h"

static bool load_runtime(const std::wstring& rt_dir, HMODULE& out_vsscript, const VSSCRIPTAPI*& out_vss, const VSAPI*& out_vs) {
    SetEnvironmentVariableW(L"VSSCRIPT_PATH", (rt_dir + L"\\VSScript.dll").c_str());
    SetEnvironmentVariableW(L"PYTHONHOME", rt_dir.c_str());
    SetEnvironmentVariableW(L"PYTHONPATH", nullptr);

    LoadLibraryExW((rt_dir + L"\\python314.dll").c_str(), nullptr, LOAD_WITH_ALTERED_SEARCH_PATH);
    LoadLibraryExW((rt_dir + L"\\Lib\\site-packages\\vapoursynth.dll").c_str(), nullptr, LOAD_WITH_ALTERED_SEARCH_PATH);
    out_vsscript = LoadLibraryExW((rt_dir + L"\\VSScript.dll").c_str(), nullptr, LOAD_WITH_ALTERED_SEARCH_PATH);
    if (!out_vsscript) {
        std::fprintf(stderr, "Failed to load VSScript.dll (err %lu)\n", GetLastError());
        return false;
    }
    using GetVssApiFn = const VSSCRIPTAPI*(VS_CC*)(int);
    auto fn = reinterpret_cast<GetVssApiFn>(GetProcAddress(out_vsscript, "getVSScriptAPI"));
    if (!fn) {
        std::fprintf(stderr, "Missing getVSScriptAPI export\n");
        return false;
    }
    out_vss = fn(VSSCRIPT_API_VERSION);
    if (!out_vss) {
        std::fprintf(stderr, "getVSScriptAPI returned null\n");
        return false;
    }
    out_vs = out_vss->getVSAPI(VAPOURSYNTH_API_VERSION);
    if (!out_vs) {
        std::fprintf(stderr, "getVSAPI returned null\n");
        return false;
    }
    return true;
}

static uint64_t frame_checksum(const VSFrame* f, int w, int h, const VSAPI* vs) {
    uint64_t sum = 0;
    for (int p = 0; p < 3; ++p) {
        const uint8_t* ptr = vs->getReadPtr(f, p);
        const ptrdiff_t st = vs->getStride(f, p);
        for (int y = 0; y < h; y += 4) {
            const uint8_t* row = ptr + static_cast<ptrdiff_t>(y) * st;
            for (int x = 0; x < w; x += 4) {
                sum = sum * 131u + row[x];
            }
        }
    }
    return sum;
}

static int run_case(
    const VSSCRIPTAPI* vss,
    const VSAPI* vs,
    const std::string& plugin_path,
    int multi,
    int mode,
    int gpu) {
    VSScript* se = vss->createScript(nullptr);
    if (!se) {
        std::fprintf(stderr, "createScript failed\n");
        return 1;
    }

    std::string escaped_path;
    for (char c : plugin_path) {
        if (c == '\\') escaped_path += "\\\\";
        else escaped_path += c;
    }

    std::string script =
        "import vapoursynth as vs\n"
        "core = vs.core\n"
        "if not hasattr(core, 'fxfg'):\n"
        "    core.std.LoadPlugin(r'" + plugin_path + "')\n"
        "W, H = 1920, 1080\n"
        "bg = core.std.BlankClip(width=W, height=H, format=vs.RGB24, length=40, fpsnum=24, fpsden=1, color=[24, 36, 56])\n"
        "fg = core.std.BlankClip(width=240, height=240, format=vs.RGB24, length=40, fpsnum=24, fpsden=1, color=[240, 200, 60])\n"
        "def move(n, clip):\n"
        "    if n == 20:\n"
        "        return core.std.BlankClip(width=W, height=H, format=vs.RGB24, length=1, fpsnum=24, fpsden=1, color=[200, 40, 40])\n"
        "    if n > 20:\n"
        "        return core.std.BlankClip(width=W, height=H, format=vs.RGB24, length=1, fpsnum=24, fpsden=1, color=[200, 40, 40])\n"
        "    x = 200 + n * 48\n"
        "    y = 360\n"
        "    pad = core.std.AddBorders(fg, left=x, right=W-240-x, top=y, bottom=H-240-y, color=[24, 36, 56])\n"
        "    return pad\n"
        "anim = core.std.FrameEval(bg, lambda n: move(n, bg))\n"
        "out = core.fxfg.Interpolate(anim, multi=" + std::to_string(multi) + ", mode=" + std::to_string(mode) + ", gpu=" + std::to_string(gpu) + ")\n"
        "out.set_output()\n";

    if (vss->evaluateBuffer(se, script.c_str(), "smoke_test.vpy") != 0) {
        std::fprintf(stderr, "evaluateBuffer failed (multi=%d mode=%d): %s\n", multi, mode, vss->getError(se));
        vss->freeScript(se);
        return 1;
    }

    VSNode* node = vss->getOutputNode(se, 0);
    if (!node) {
        std::fprintf(stderr, "getOutputNode returned null (multi=%d mode=%d)\n", multi, mode);
        vss->freeScript(se);
        return 1;
    }

    const VSVideoInfo* vi = vs->getVideoInfo(node);
    const int want_len = 40 * multi;
    const int64_t want_fps_num = 24 * multi;
    if (!vi || vi->width != 1920 || vi->height != 1080 || vi->numFrames != want_len ||
        vi->fpsNum != want_fps_num || vi->fpsDen != 1) {
        std::fprintf(stderr, "Unexpected VideoInfo for multi=%d mode=%d: %dx%d len=%d fps=%lld/%lld\n",
                     multi, mode, vi ? vi->width : 0, vi ? vi->height : 0,
                     vi ? vi->numFrames : 0,
                     vi ? static_cast<long long>(vi->fpsNum) : 0LL,
                     vi ? static_cast<long long>(vi->fpsDen) : 0LL);
        vs->freeNode(node);
        vss->freeScript(se);
        return 1;
    }

    char err_buf[512]{};
    // Warm up first pair (includes first shader dispatch).
    for (int i = 0; i < multi; ++i) {
        const VSFrame* f = vs->getFrame(i, node, err_buf, sizeof(err_buf));
        if (!f) {
            std::fprintf(stderr, "Warmup frame %d failed: %s\n", i, err_buf);
            vs->freeNode(node);
            vss->freeScript(se);
            return 1;
        }
        vs->freeFrame(f);
    }

    const int bench_frames = 60;
    const int start_frame = multi * 2;
    uint64_t prev_sum = 0;
    int changed_pairs = 0;
    int nonzero_frames = 0;
    const auto t0 = std::chrono::steady_clock::now();
    for (int i = 0; i < bench_frames; ++i) {
        const int idx = start_frame + i;
        const VSFrame* f = vs->getFrame(idx, node, err_buf, sizeof(err_buf));
        if (!f) {
            std::fprintf(stderr, "Frame %d failed: %s\n", idx, err_buf);
            vs->freeNode(node);
            vss->freeScript(se);
            return 1;
        }
        const uint64_t cs = frame_checksum(f, 1920, 1080, vs);
        if (cs != 0) ++nonzero_frames;
        if (i > 0 && cs != prev_sum) ++changed_pairs;
        prev_sum = cs;
        vs->freeFrame(f);
    }
    const auto t1 = std::chrono::steady_clock::now();
    const double secs = std::chrono::duration<double>(t1 - t0).count();
    const double out_fps = bench_frames / secs;

    // Random seek test (forward jump past hard cut, then backward seek).
    const int seek_indices[] = {20 * multi - 1, 20 * multi, 20 * multi + 1, 3 * multi + 1, 0, 39 * multi + (multi - 1)};
    for (int idx : seek_indices) {
        const VSFrame* f = vs->getFrame(idx, node, err_buf, sizeof(err_buf));
        if (!f) {
            std::fprintf(stderr, "Seek frame %d failed: %s\n", idx, err_buf);
            vs->freeNode(node);
            vss->freeScript(se);
            return 1;
        }
        vs->freeFrame(f);
    }

    const char* mode_name = mode == 1 ? "perf" : "std ";
    std::printf("PASS  1080p  %dx  mode=%s  out=%d frames in %.3fs (%.1f fps)  nonzero=%d/%d  changed=%d\n",
                multi, mode_name, bench_frames, secs, out_fps, nonzero_frames, bench_frames, changed_pairs);

    if (nonzero_frames != bench_frames || changed_pairs < 5) {
        std::fprintf(stderr, "Sanity check failed: nonzero=%d changed=%d\n", nonzero_frames, changed_pairs);
        vs->freeNode(node);
        vss->freeScript(se);
        return 1;
    }

    vs->freeNode(node);
    vss->freeScript(se);
    return 0;
}

int main(int argc, char** argv) {
    const std::wstring rt_dir = L"D:\\LinPlayer\\userdata\\components\\interp\\runtime-1";
    std::string plugin_path = "D:\\LinPlayer\\userdata\\components\\interp\\runtime-1\\vs-plugins\\vsfrayxel.dll";
    int gpu = 0;
    if (argc >= 2) plugin_path = argv[1];
    if (argc >= 3) gpu = std::atoi(argv[2]);

    HMODULE vsscript_mod = nullptr;
    const VSSCRIPTAPI* vss = nullptr;
    const VSAPI* vs = nullptr;
    if (!load_runtime(rt_dir, vsscript_mod, vss, vs)) {
        return 1;
    }

    int failures = 0;
    for (int mode : {0, 1}) {
        for (int multi : {2, 3, 4}) {
            failures += run_case(vss, vs, plugin_path, multi, mode, gpu);
        }
    }
    return failures ? 1 : 0;
}
