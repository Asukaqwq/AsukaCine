#include <jni.h>
#include <android/hardware_buffer.h>
#include <android/hardware_buffer_jni.h>
#include <android/log.h>
#include <android/native_window.h>
#include <android/native_window_jni.h>
#include <dlfcn.h>
#include <pthread.h>
#include <vulkan/vulkan.h>

#include "fxrt_abi.h"

#include <algorithm>
#include <array>
#include <atomic>
#include <chrono>
#include <condition_variable>
#include <cstdint>
#include <cstdio>
#include <cstring>
#include <deque>
#include <mutex>
#include <string>
#include <thread>
#include <vector>

#define TAG "LinPlayer-FXFG-Host"
#define LOGI(...) __android_log_print(ANDROID_LOG_INFO, TAG, __VA_ARGS__)
#define LOGW(...) __android_log_print(ANDROID_LOG_WARN, TAG, __VA_ARGS__)
#define LOGE(...) __android_log_print(ANDROID_LOG_ERROR, TAG, __VA_ARGS__)

namespace {

constexpr int kOk = 0;
constexpr int kAlreadyInit = -40;
constexpr int kSessionFailed = -41;
constexpr int kFramegenFailed = -42;
constexpr int kBufferAllocFailed = -43;
constexpr int kMaxOutputs = FX_MAX_OUTPUTS;
constexpr int kMaxSlots = 2;
constexpr uint32_t kHashW = 16;
constexpr uint32_t kHashH = 9;
constexpr uint32_t kHashCells = kHashW * kHashH;
constexpr int kDupMeanTh = 1;
constexpr int kDupBlockTh = 4;
constexpr uint32_t kDupMaxStreak = 8;

struct Frame {
    AHardwareBuffer *ahb = nullptr;
    int64_t timestampNs = 0;
    int64_t pushNs = 0;
};

struct ImportedAhb {
    VkImage image = VK_NULL_HANDLE;
    VkDeviceMemory memory = VK_NULL_HANDLE;
    VkFormat format = VK_FORMAT_UNDEFINED;
    uint32_t width = 0;
    uint32_t height = 0;
};

struct AhbCacheEntry {
    uint64_t key = 0;
    AHardwareBuffer *ahbRef = nullptr; // 仅 API < 31 无法取 getId 时持引用防地址复用
    ImportedAhb imp{};
    uint64_t lastUse = 0;
};

using AhbGetIdFn = int (*)(const AHardwareBuffer *, uint64_t *);
constexpr size_t kAhbCacheMax = 8;

struct FrameSlot {
    VkImage inputCopy = VK_NULL_HANDLE;
    VkDeviceMemory inputCopyMem = VK_NULL_HANDLE;
    std::array<VkImage, kMaxOutputs> outputs{};
    std::array<VkDeviceMemory, kMaxOutputs> outputMems{};
    bool outputsInit = false;
    bool inUse = false;
    bool bypass = false;
    uint32_t multiplier = 2;
    uint32_t validMask = 0;
    int64_t spacingNs = 16'666'667LL;
    int64_t startNs = 0;
    int64_t pushNs = 0;
    double queueMs = 0.0;
    uint64_t serial = 0;
};

struct HostState {
    void *engineLib = nullptr;
    FxRtGetApiVkFn getApiFn = nullptr;

    VkInstance instance = VK_NULL_HANDLE;
    VkPhysicalDevice gpu = VK_NULL_HANDLE;
    VkDevice device = VK_NULL_HANDLE;
    VkQueue queue = VK_NULL_HANDLE;
    uint32_t queueFamily = UINT32_MAX;

    // 关键修复：workerLoop 与 presenterLoop 各自持有独立的 VkCommandPool，
    // 彻底消除并发重置/录制同一命令池触发的 Vulkan 未定义行为（Scudo 崩溃 / SIGSEGV）。
    VkCommandPool commandPoolA = VK_NULL_HANDLE;
    VkCommandPool commandPoolB = VK_NULL_HANDLE;
    VkCommandBuffer cmdA = VK_NULL_HANDLE;
    VkCommandBuffer cmdB = VK_NULL_HANDLE;
    VkCommandBuffer cmdHash = VK_NULL_HANDLE;
    VkFence fenceA = VK_NULL_HANDLE;
    VkFence fenceB = VK_NULL_HANDLE;
    VkFence fenceHash = VK_NULL_HANDLE;
    bool fenceAInFlight = false;
    bool fenceBInFlight = false;
    bool fenceHashInFlight = false;
    std::atomic<bool> deviceLost{false};

    // 纯 GPU 16x9 亮度缩略比对资源：避免在 ImageReader 上加 USAGE_CPU_READ_OFTEN，保留 Adreno UBWC 压缩
    VkImage hashImg = VK_NULL_HANDLE;
    VkDeviceMemory hashImgMem = VK_NULL_HANDLE;
    VkBuffer hashBuf = VK_NULL_HANDLE;
    VkDeviceMemory hashBufMem = VK_NULL_HANDLE;
    void *hashBufMapped = nullptr;
    std::array<uint8_t, kHashCells> prevLuma{};
    bool havePrevLuma = false;
    uint32_t dupStreak = 0;

    PFN_vkCreateAndroidSurfaceKHR pCreateAndroidSurface = nullptr;
    PFN_vkDestroySurfaceKHR pDestroySurface = nullptr;
    PFN_vkGetPhysicalDeviceSurfaceSupportKHR pSurfaceSupport = nullptr;
    PFN_vkGetPhysicalDeviceSurfaceCapabilitiesKHR pSurfaceCaps = nullptr;
    PFN_vkGetPhysicalDeviceSurfaceFormatsKHR pSurfaceFormats = nullptr;
    PFN_vkCreateSwapchainKHR pCreateSwapchain = nullptr;
    PFN_vkDestroySwapchainKHR pDestroySwapchain = nullptr;
    PFN_vkGetSwapchainImagesKHR pGetSwapchainImages = nullptr;
    PFN_vkAcquireNextImageKHR pAcquireNextImage = nullptr;
    PFN_vkQueuePresentKHR pQueuePresent = nullptr;
    PFN_vkGetAndroidHardwareBufferPropertiesANDROID pGetAhbProps = nullptr;

    VkSurfaceKHR surface = VK_NULL_HANDLE;
    VkSwapchainKHR swapchain = VK_NULL_HANDLE;
    VkFormat swapFormat = VK_FORMAT_R8G8B8A8_UNORM;
    VkExtent2D swapExtent{};
    VkSurfaceTransformFlagBitsKHR swapTransform = VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR;
    VkSurfaceTransformFlagBitsKHR currentTransform = VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR;
    std::atomic<uint32_t> lastAhbW{0}, lastAhbH{0};
    std::vector<VkImage> swapImages;
    std::vector<VkSemaphore> renderSems;
    VkSemaphore acquireSem = VK_NULL_HANDLE;
    bool swapOutOfDate = false;
    AhbGetIdFn pAhbGetId = nullptr;
    bool ahbGetIdResolved = false;
    std::vector<AhbCacheEntry> ahbCache;
    uint64_t ahbCacheTick = 0;

    ANativeWindow *curWin = nullptr;
    uint32_t curW = 0, curH = 0;
    uint64_t curGen = 0;
    ANativeWindow *pendingWin = nullptr;
    uint32_t pendingW = 0, pendingH = 0;
    uint64_t pendingGen = 0;
    // 在 mu 保护下记录最近一次生效或待生效的窗口指针与尺寸，防止重复 setOutputSurface 重建 Swapchain
    ANativeWindow *lastSetWin = nullptr;
    uint32_t lastSetW = 0, lastSetH = 0;
    bool hasLastSet = false;

    FxRtApiVk api{};
    FxRtStreamVk *stream = nullptr;
    FxRtCaps caps{};
    std::array<FrameSlot, kMaxSlots> slots{};

    uint32_t width = 0, height = 0, multiplier = 2;
    bool performance = false;
    bool halfFlow = false;
    bool wideMotion = false;
    bool gpuTiming = false;
    std::atomic<bool> initialized{false};
    std::atomic<bool> bypass{false};
    std::atomic<int64_t> vsyncPeriodNs{0};

    uint64_t frameId = 0;
    uint64_t fxTimestamp = 0;
    bool haveSourceTs = false;
    int64_t lastSourceTs = 0;
    bool wasBypassed = false;

    std::atomic<uint64_t> generatedCount{0};
    std::atomic<uint64_t> postedCount{0};
    std::atomic<uint64_t> uniqueCount{0};
    std::atomic<uint64_t> skippedDupCount{0};
    std::atomic<uint64_t> captureCount{0};

    std::mutex statMu;
    std::string diag = "FXFG idle";
    double latencyMs = 0.0;
    double queueMs = 0.0;
    double flowMs = 0.0;
    double fusionMs = 0.0;
    int64_t statWindowStartNs = 0;
    double windowQueueSumMs = 0.0;
    double windowLatencySumMs = 0.0;
    uint64_t windowFrames = 0;

    std::mutex lifecycleMu;
    std::mutex queueMu;

    std::thread worker;
    std::mutex mu;
    std::condition_variable cv;
    bool stop = false;
    bool hasPending = false;
    Frame pending{};

    std::thread presenter;
    std::mutex presentMu;
    std::condition_variable presentCv;
    std::deque<int> presentQueue;
    bool presentStop = false;
    std::atomic<bool> surfaceDirty{false};

    void setDiag(const std::string &s) {
        std::lock_guard<std::mutex> lk(statMu);
        diag = s;
    }

    std::string getDiag() {
        std::lock_guard<std::mutex> lk(statMu);
        return diag;
    }
};

HostState g;

bool loadEngineApi() {
    if (g.getApiFn) return true;
    // 优先加载官方 Frayxel Android Vulkan SDK (`libfrayxel_vk.so` v0.9.1)，兼容兜底旧库名 `libfxfg-android.so`。
    const char *candidates[] = {"libfrayxel_vk.so", "libfxfg-android.so"};
    void *h = nullptr;
    const char *loadedName = nullptr;
    for (const char *name : candidates) {
        h = dlopen(name, RTLD_NOW | RTLD_NOLOAD);
        if (!h) h = dlopen(name, RTLD_NOW);
        if (h) {
            loadedName = name;
            break;
        }
    }
    if (!h) {
        LOGE("dlopen libfrayxel_vk.so / libfxfg-android.so failed: %s", dlerror());
        return false;
    }
    auto fn = reinterpret_cast<FxRtGetApiVkFn>(dlsym(h, "fxGetRealtimeApiVulkan"));
    if (!fn) {
        LOGE("dlsym fxGetRealtimeApiVulkan in %s failed: %s", loadedName, dlerror());
        return false;
    }
    if (auto verFn = reinterpret_cast<FxGetVersionFn>(dlsym(h, "fxGetVersion"))) {
        uint32_t v = verFn();
        LOGI("loaded %s (Frayxel SDK v%u.%u.%u)", loadedName, (v >> 24) & 0xFFu,
             (v >> 16) & 0xFFu, v & 0xFFFFu);
    } else {
        LOGI("loaded %s", loadedName);
    }
    g.engineLib = h;
    g.getApiFn = fn;
    return true;
}

bool hasExtension(const std::vector<VkExtensionProperties> &list, const char *name) {
    for (const auto &e : list) {
        if (std::strcmp(e.extensionName, name) == 0) return true;
    }
    return false;
}

uint32_t findMemoryType(uint32_t bits, VkMemoryPropertyFlags want) {
    VkPhysicalDeviceMemoryProperties props{};
    vkGetPhysicalDeviceMemoryProperties(g.gpu, &props);
    for (uint32_t i = 0; i < props.memoryTypeCount; ++i) {
        if ((bits & (1u << i)) && (props.memoryTypes[i].propertyFlags & want) == want) return i;
    }
    for (uint32_t i = 0; i < props.memoryTypeCount; ++i) {
        if (bits & (1u << i)) return i;
    }
    return UINT32_MAX;
}

void barrier(VkCommandBuffer cmd, VkImage image, VkImageLayout oldLayout, VkImageLayout newLayout,
             VkAccessFlags srcAccess, VkAccessFlags dstAccess, VkPipelineStageFlags srcStage,
             VkPipelineStageFlags dstStage, uint32_t srcQueue = VK_QUEUE_FAMILY_IGNORED,
             uint32_t dstQueue = VK_QUEUE_FAMILY_IGNORED) {
    VkImageMemoryBarrier b{VK_STRUCTURE_TYPE_IMAGE_MEMORY_BARRIER};
    b.srcAccessMask = srcAccess;
    b.dstAccessMask = dstAccess;
    b.oldLayout = oldLayout;
    b.newLayout = newLayout;
    b.srcQueueFamilyIndex = srcQueue;
    b.dstQueueFamilyIndex = dstQueue;
    b.image = image;
    b.subresourceRange = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 1, 0, 1};
    vkCmdPipelineBarrier(cmd, srcStage, dstStage, 0, 0, nullptr, 0, nullptr, 1, &b);
}

bool waitFence(VkFence fence, bool &inFlight, uint64_t timeoutNs = 5'000'000'000ULL) {
    if (!inFlight) return true;
    VkResult rc = vkWaitForFences(g.device, 1, &fence, VK_TRUE, timeoutNs);
    if (rc == VK_SUCCESS) {
        inFlight = false;
        return true;
    }
    if (rc == VK_ERROR_DEVICE_LOST) {
        g.deviceLost.store(true);
    }
    LOGE("vkWaitForFences failed rc=%d", (int)rc);
    return false;
}

bool makeImage(VkFormat format, uint32_t w, uint32_t h, VkImageUsageFlags usage,
               VkImage &image, VkDeviceMemory &memory) {
    VkImageCreateInfo ci{VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO};
    ci.imageType = VK_IMAGE_TYPE_2D;
    ci.format = format;
    ci.extent = {w, h, 1};
    ci.mipLevels = 1;
    ci.arrayLayers = 1;
    ci.samples = VK_SAMPLE_COUNT_1_BIT;
    ci.tiling = VK_IMAGE_TILING_OPTIMAL;
    ci.usage = usage;
    ci.sharingMode = VK_SHARING_MODE_EXCLUSIVE;
    ci.initialLayout = VK_IMAGE_LAYOUT_UNDEFINED;
    VkResult rc = vkCreateImage(g.device, &ci, nullptr, &image);
    if (rc != VK_SUCCESS) {
        LOGE("vkCreateImage failed rc=%d", (int)rc);
        return false;
    }
    VkMemoryRequirements req{};
    vkGetImageMemoryRequirements(g.device, image, &req);
    uint32_t type = findMemoryType(req.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT);
    if (type == UINT32_MAX) {
        vkDestroyImage(g.device, image, nullptr);
        image = VK_NULL_HANDLE;
        return false;
    }
    VkMemoryAllocateInfo ai{VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO};
    ai.allocationSize = req.size;
    ai.memoryTypeIndex = type;
    rc = vkAllocateMemory(g.device, &ai, nullptr, &memory);
    if (rc != VK_SUCCESS) {
        vkDestroyImage(g.device, image, nullptr);
        image = VK_NULL_HANDLE;
        return false;
    }
    rc = vkBindImageMemory(g.device, image, memory, 0);
    if (rc != VK_SUCCESS) {
        vkFreeMemory(g.device, memory, nullptr);
        vkDestroyImage(g.device, image, nullptr);
        image = VK_NULL_HANDLE;
        memory = VK_NULL_HANDLE;
        return false;
    }
    return true;
}

void destroySwapchain() {
    if (!g.device) return;
    {
        std::lock_guard<std::mutex> qlk(g.queueMu);
        vkDeviceWaitIdle(g.device);
    }
    g.fenceBInFlight = false;
    for (auto s : g.renderSems) {
        if (s) vkDestroySemaphore(g.device, s, nullptr);
    }
    g.renderSems.clear();
    if (g.acquireSem) {
        vkDestroySemaphore(g.device, g.acquireSem, nullptr);
        g.acquireSem = VK_NULL_HANDLE;
    }
    if (g.swapchain) {
        g.pDestroySwapchain(g.device, g.swapchain, nullptr);
        g.swapchain = VK_NULL_HANDLE;
    }
    if (g.surface) {
        g.pDestroySurface(g.instance, g.surface, nullptr);
        g.surface = VK_NULL_HANDLE;
    }
    g.swapImages.clear();
    g.swapOutOfDate = false;
}

void destroyVulkanObjects() {
    destroySwapchain();
    if (g.device) {
        {
            std::lock_guard<std::mutex> qlk(g.queueMu);
            vkDeviceWaitIdle(g.device);
        }
        for (auto &e : g.ahbCache) {
            if (e.imp.memory) vkFreeMemory(g.device, e.imp.memory, nullptr);
            if (e.imp.image) vkDestroyImage(g.device, e.imp.image, nullptr);
            if (e.ahbRef) AHardwareBuffer_release(e.ahbRef);
        }
        g.ahbCache.clear();
        for (auto &slot : g.slots) {
            for (uint32_t i = 0; i < kMaxOutputs; ++i) {
                if (slot.outputs[i]) vkDestroyImage(g.device, slot.outputs[i], nullptr);
                if (slot.outputMems[i]) vkFreeMemory(g.device, slot.outputMems[i], nullptr);
            }
            if (slot.inputCopy) vkDestroyImage(g.device, slot.inputCopy, nullptr);
            if (slot.inputCopyMem) vkFreeMemory(g.device, slot.inputCopyMem, nullptr);
            slot = {};
        }
        if (g.hashBufMapped && g.hashBufMem) {
            vkUnmapMemory(g.device, g.hashBufMem);
            g.hashBufMapped = nullptr;
        }
        if (g.hashBuf) vkDestroyBuffer(g.device, g.hashBuf, nullptr);
        if (g.hashBufMem) vkFreeMemory(g.device, g.hashBufMem, nullptr);
        g.hashBuf = VK_NULL_HANDLE;
        g.hashBufMem = VK_NULL_HANDLE;
        if (g.hashImg) vkDestroyImage(g.device, g.hashImg, nullptr);
        if (g.hashImgMem) vkFreeMemory(g.device, g.hashImgMem, nullptr);
        g.hashImg = VK_NULL_HANDLE;
        g.hashImgMem = VK_NULL_HANDLE;
        if (g.cmdA && g.commandPoolA) vkFreeCommandBuffers(g.device, g.commandPoolA, 1, &g.cmdA);
        if (g.cmdHash && g.commandPoolA) vkFreeCommandBuffers(g.device, g.commandPoolA, 1, &g.cmdHash);
        if (g.cmdB && g.commandPoolB) vkFreeCommandBuffers(g.device, g.commandPoolB, 1, &g.cmdB);
        g.cmdA = g.cmdB = g.cmdHash = VK_NULL_HANDLE;
        if (g.fenceA) vkDestroyFence(g.device, g.fenceA, nullptr);
        if (g.fenceB) vkDestroyFence(g.device, g.fenceB, nullptr);
        if (g.fenceHash) vkDestroyFence(g.device, g.fenceHash, nullptr);
        g.fenceA = g.fenceB = g.fenceHash = VK_NULL_HANDLE;
        g.fenceAInFlight = g.fenceBInFlight = g.fenceHashInFlight = false;
        if (g.commandPoolA) vkDestroyCommandPool(g.device, g.commandPoolA, nullptr);
        if (g.commandPoolB) vkDestroyCommandPool(g.device, g.commandPoolB, nullptr);
        g.commandPoolA = g.commandPoolB = VK_NULL_HANDLE;
        vkDestroyDevice(g.device, nullptr);
        g.device = VK_NULL_HANDLE;
    }
    if (g.instance) {
        vkDestroyInstance(g.instance, nullptr);
        g.instance = VK_NULL_HANDLE;
    }
    g.gpu = VK_NULL_HANDLE;
    g.queue = VK_NULL_HANDLE;
    g.queueFamily = UINT32_MAX;
    g.deviceLost.store(false);
}

bool createInstanceAndDevice() {
    uint32_t instCount = 0;
    vkEnumerateInstanceExtensionProperties(nullptr, &instCount, nullptr);
    std::vector<VkExtensionProperties> instExt(instCount);
    vkEnumerateInstanceExtensionProperties(nullptr, &instCount, instExt.data());
    std::vector<const char *> enabled;
    for (const char *name : {VK_KHR_SURFACE_EXTENSION_NAME, VK_KHR_ANDROID_SURFACE_EXTENSION_NAME}) {
        if (hasExtension(instExt, name)) enabled.push_back(name);
        else LOGE("missing instance extension %s", name);
    }
    if (enabled.size() < 2) return false;

    VkApplicationInfo app{VK_STRUCTURE_TYPE_APPLICATION_INFO};
    app.pApplicationName = "LinPlayer FXFG";
    app.applicationVersion = 1;
    app.pEngineName = "Frayxel";
    app.engineVersion = 1;
    app.apiVersion = VK_API_VERSION_1_1;

    VkInstanceCreateInfo ici{VK_STRUCTURE_TYPE_INSTANCE_CREATE_INFO};
    ici.pApplicationInfo = &app;
    ici.enabledExtensionCount = (uint32_t)enabled.size();
    ici.ppEnabledExtensionNames = enabled.data();
    VkResult rc = vkCreateInstance(&ici, nullptr, &g.instance);
    if (rc != VK_SUCCESS) {
        LOGE("vkCreateInstance failed rc=%d", (int)rc);
        return false;
    }

    g.pCreateAndroidSurface = (PFN_vkCreateAndroidSurfaceKHR)vkGetInstanceProcAddr(g.instance, "vkCreateAndroidSurfaceKHR");
    g.pDestroySurface = (PFN_vkDestroySurfaceKHR)vkGetInstanceProcAddr(g.instance, "vkDestroySurfaceKHR");
    g.pSurfaceSupport = (PFN_vkGetPhysicalDeviceSurfaceSupportKHR)vkGetInstanceProcAddr(g.instance, "vkGetPhysicalDeviceSurfaceSupportKHR");
    g.pSurfaceCaps = (PFN_vkGetPhysicalDeviceSurfaceCapabilitiesKHR)vkGetInstanceProcAddr(g.instance, "vkGetPhysicalDeviceSurfaceCapabilitiesKHR");
    g.pSurfaceFormats = (PFN_vkGetPhysicalDeviceSurfaceFormatsKHR)vkGetInstanceProcAddr(g.instance, "vkGetPhysicalDeviceSurfaceFormatsKHR");
    g.pCreateSwapchain = (PFN_vkCreateSwapchainKHR)vkGetInstanceProcAddr(g.instance, "vkCreateSwapchainKHR");
    g.pDestroySwapchain = (PFN_vkDestroySwapchainKHR)vkGetInstanceProcAddr(g.instance, "vkDestroySwapchainKHR");
    g.pGetSwapchainImages = (PFN_vkGetSwapchainImagesKHR)vkGetInstanceProcAddr(g.instance, "vkGetSwapchainImagesKHR");
    g.pAcquireNextImage = (PFN_vkAcquireNextImageKHR)vkGetInstanceProcAddr(g.instance, "vkAcquireNextImageKHR");
    g.pQueuePresent = (PFN_vkQueuePresentKHR)vkGetInstanceProcAddr(g.instance, "vkQueuePresentKHR");
    if (!g.pCreateAndroidSurface || !g.pDestroySurface || !g.pSurfaceSupport || !g.pSurfaceCaps ||
        !g.pSurfaceFormats || !g.pCreateSwapchain || !g.pDestroySwapchain || !g.pGetSwapchainImages ||
        !g.pAcquireNextImage || !g.pQueuePresent) {
        LOGE("failed to resolve surface/swapchain entry points");
        return false;
    }

    uint32_t devCount = 0;
    vkEnumeratePhysicalDevices(g.instance, &devCount, nullptr);
    if (devCount == 0) return false;
    std::vector<VkPhysicalDevice> devs(devCount);
    vkEnumeratePhysicalDevices(g.instance, &devCount, devs.data());

    for (VkPhysicalDevice pd : devs) {
        uint32_t extCount = 0;
        vkEnumerateDeviceExtensionProperties(pd, nullptr, &extCount, nullptr);
        std::vector<VkExtensionProperties> exts(extCount);
        vkEnumerateDeviceExtensionProperties(pd, nullptr, &extCount, exts.data());
        if (!hasExtension(exts, VK_KHR_SWAPCHAIN_EXTENSION_NAME) ||
            !hasExtension(exts, VK_ANDROID_EXTERNAL_MEMORY_ANDROID_HARDWARE_BUFFER_EXTENSION_NAME))
            continue;
        VkPhysicalDeviceProperties props{};
        vkGetPhysicalDeviceProperties(pd, &props);
        if (props.apiVersion < VK_API_VERSION_1_1) continue;
        VkPhysicalDeviceFeatures feat{};
        vkGetPhysicalDeviceFeatures(pd, &feat);
        if (!feat.shaderStorageImageWriteWithoutFormat) continue;

        uint32_t qCount = 0;
        vkGetPhysicalDeviceQueueFamilyProperties(pd, &qCount, nullptr);
        std::vector<VkQueueFamilyProperties> qs(qCount);
        vkGetPhysicalDeviceQueueFamilyProperties(pd, &qCount, qs.data());
        uint32_t chosen = UINT32_MAX;
        for (uint32_t i = 0; i < qCount; ++i) {
            auto flags = qs[i].queueFlags;
            if ((flags & VK_QUEUE_GRAPHICS_BIT) && (flags & VK_QUEUE_COMPUTE_BIT)) {
                chosen = i;
                break;
            }
        }
        if (chosen == UINT32_MAX) continue;
        g.gpu = pd;
        g.queueFamily = chosen;
        std::vector<const char *> devExt;
        devExt.push_back(VK_KHR_SWAPCHAIN_EXTENSION_NAME);
        devExt.push_back(VK_ANDROID_EXTERNAL_MEMORY_ANDROID_HARDWARE_BUFFER_EXTENSION_NAME);
        if (hasExtension(exts, VK_KHR_EXTERNAL_MEMORY_EXTENSION_NAME))
            devExt.push_back(VK_KHR_EXTERNAL_MEMORY_EXTENSION_NAME);
        VkPhysicalDeviceFeatures enable{};
        enable.shaderStorageImageWriteWithoutFormat = VK_TRUE;
        VkDeviceCreateInfo dci{VK_STRUCTURE_TYPE_DEVICE_CREATE_INFO};
        float priority = 1.0f;
        VkDeviceQueueCreateInfo qci{VK_STRUCTURE_TYPE_DEVICE_QUEUE_CREATE_INFO};
        qci.queueFamilyIndex = chosen;
        qci.queueCount = 1;
        qci.pQueuePriorities = &priority;
        dci.queueCreateInfoCount = 1;
        dci.pQueueCreateInfos = &qci;
        dci.enabledExtensionCount = (uint32_t)devExt.size();
        dci.ppEnabledExtensionNames = devExt.data();
        dci.pEnabledFeatures = &enable;
        rc = vkCreateDevice(pd, &dci, nullptr, &g.device);
        if (rc != VK_SUCCESS) {
            LOGE("vkCreateDevice failed rc=%d", (int)rc);
            g.gpu = VK_NULL_HANDLE;
            continue;
        }
        vkGetDeviceQueue(g.device, chosen, 0, &g.queue);
        g.pGetAhbProps = (PFN_vkGetAndroidHardwareBufferPropertiesANDROID)vkGetDeviceProcAddr(
            g.device, "vkGetAndroidHardwareBufferPropertiesANDROID");
        if (!g.pGetAhbProps)
            g.pGetAhbProps = (PFN_vkGetAndroidHardwareBufferPropertiesANDROID)vkGetInstanceProcAddr(
                g.instance, "vkGetAndroidHardwareBufferPropertiesANDROID");
        LOGI("GPU=%s api=%u.%u family=%u", props.deviceName,
             VK_VERSION_MAJOR(props.apiVersion), VK_VERSION_MINOR(props.apiVersion), chosen);
        break;
    }
    if (!g.device) {
        LOGE("no suitable Vulkan device");
        return false;
    }

    VkCommandPoolCreateInfo cpci{VK_STRUCTURE_TYPE_COMMAND_POOL_CREATE_INFO};
    cpci.flags = VK_COMMAND_POOL_CREATE_RESET_COMMAND_BUFFER_BIT;
    cpci.queueFamilyIndex = g.queueFamily;
    if (vkCreateCommandPool(g.device, &cpci, nullptr, &g.commandPoolA) != VK_SUCCESS) return false;
    if (vkCreateCommandPool(g.device, &cpci, nullptr, &g.commandPoolB) != VK_SUCCESS) return false;

    VkCommandBufferAllocateInfo cbaiA{VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO};
    cbaiA.commandPool = g.commandPoolA;
    cbaiA.level = VK_COMMAND_BUFFER_LEVEL_PRIMARY;
    cbaiA.commandBufferCount = 1;
    if (vkAllocateCommandBuffers(g.device, &cbaiA, &g.cmdA) != VK_SUCCESS) return false;
    if (vkAllocateCommandBuffers(g.device, &cbaiA, &g.cmdHash) != VK_SUCCESS) return false;

    VkCommandBufferAllocateInfo cbaiB{VK_STRUCTURE_TYPE_COMMAND_BUFFER_ALLOCATE_INFO};
    cbaiB.commandPool = g.commandPoolB;
    cbaiB.level = VK_COMMAND_BUFFER_LEVEL_PRIMARY;
    cbaiB.commandBufferCount = 1;
    if (vkAllocateCommandBuffers(g.device, &cbaiB, &g.cmdB) != VK_SUCCESS) return false;

    VkFenceCreateInfo fci{VK_STRUCTURE_TYPE_FENCE_CREATE_INFO};
    fci.flags = VK_FENCE_CREATE_SIGNALED_BIT;
    if (vkCreateFence(g.device, &fci, nullptr, &g.fenceA) != VK_SUCCESS) return false;
    if (vkCreateFence(g.device, &fci, nullptr, &g.fenceB) != VK_SUCCESS) return false;
    if (vkCreateFence(g.device, &fci, nullptr, &g.fenceHash) != VK_SUCCESS) return false;
    g.fenceAInFlight = g.fenceBInFlight = g.fenceHashInFlight = false;

    if (!makeImage(VK_FORMAT_R8G8B8A8_UNORM, kHashW, kHashH,
                   VK_IMAGE_USAGE_TRANSFER_DST_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT,
                   g.hashImg, g.hashImgMem)) {
        return false;
    }
    VkBufferCreateInfo bci{VK_STRUCTURE_TYPE_BUFFER_CREATE_INFO};
    bci.size = (VkDeviceSize)kHashCells * 4u;
    bci.usage = VK_BUFFER_USAGE_TRANSFER_DST_BIT;
    bci.sharingMode = VK_SHARING_MODE_EXCLUSIVE;
    if (vkCreateBuffer(g.device, &bci, nullptr, &g.hashBuf) != VK_SUCCESS) return false;
    VkMemoryRequirements breq{};
    vkGetBufferMemoryRequirements(g.device, g.hashBuf, &breq);
    uint32_t btype = findMemoryType(breq.memoryTypeBits,
                                    VK_MEMORY_PROPERTY_HOST_VISIBLE_BIT | VK_MEMORY_PROPERTY_HOST_COHERENT_BIT);
    if (btype == UINT32_MAX) return false;
    VkMemoryAllocateInfo bai{VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO};
    bai.allocationSize = breq.size;
    bai.memoryTypeIndex = btype;
    if (vkAllocateMemory(g.device, &bai, nullptr, &g.hashBufMem) != VK_SUCCESS) return false;
    if (vkBindBufferMemory(g.device, g.hashBuf, g.hashBufMem, 0) != VK_SUCCESS) return false;
    if (vkMapMemory(g.device, g.hashBufMem, 0, bci.size, 0, &g.hashBufMapped) != VK_SUCCESS) return false;
    return true;
}

bool createFrayxel() {
    if (!loadEngineApi()) return false;
    g.api = {};
    g.api.structSize = sizeof(g.api);
    int32_t rc = g.getApiFn(FXRT_ABI_V2, &g.api);
    if (rc != FXRT_OK || !g.api.getCaps || !g.api.create || !g.api.record ||
        !g.api.submitted || !g.api.retire || !g.api.destroy || !g.api.queryFormat) {
        LOGE("fxGetRealtimeApiVulkan failed rc=%d", (int)rc);
        return false;
    }
    g.caps = {};
    g.caps.structSize = sizeof(g.caps);
    rc = g.api.getCaps(g.gpu, g.device, g.queueFamily, &g.caps);
    if (rc != FXRT_OK || !(g.caps.flags & FXRT_CAP_FLOW)) {
        LOGE("Frayxel caps unsupported rc=%d flags=0x%x", (int)rc, g.caps.flags);
        return false;
    }
    FxRtConfig cfg{};
    cfg.structSize = sizeof(cfg);
    cfg.algorithm = FXRT_FLOW;
    cfg.shaderVariant = g.performance ? FXRT_PERFORMANCE : FXRT_STANDARD;
    if (g.halfFlow) cfg.options |= FXRT_HALF_FLOW;
    if (g.wideMotion) cfg.options |= FXRT_WIDE_MOTION;
    if (g.gpuTiming) cfg.options |= FXRT_TIMING;
    cfg.lumaMode = 0;
    rc = g.api.create(g.gpu, g.device, g.queueFamily, &cfg, 0, &g.stream);
    if (rc != FXRT_OK || !g.stream) {
        LOGE("Frayxel create failed rc=%d err=%s", (int)rc,
             g.api.lastError ? g.api.lastError() : "");
        g.stream = nullptr;
        return false;
    }
    uint32_t flags = 0;
    rc = g.api.queryFormat(g.stream, VK_FORMAT_R8G8B8A8_UNORM, &flags);
    if (rc != FXRT_OK || (flags & (FX_FORMAT_INPUT | FX_FORMAT_OUTPUT)) !=
                             (FX_FORMAT_INPUT | FX_FORMAT_OUTPUT)) {
        LOGE("Frayxel format unsupported rc=%d flags=0x%x", (int)rc, flags);
        g.api.destroy(g.stream);
        g.stream = nullptr;
        return false;
    }
    LOGI("Frayxel stream ready caps=0x%x maxMult=%u variant=%s%s%s%s", g.caps.flags,
         g.caps.maxFlowMultiplier, g.performance ? "perf" : "std",
         g.halfFlow ? "+half" : "", g.wideMotion ? "+wide" : "",
         g.gpuTiming ? "+timing" : "");
    return true;
}

bool createImages() {
    for (auto &slot : g.slots) {
        slot = {};
        if (!makeImage(VK_FORMAT_R8G8B8A8_UNORM, g.width, g.height,
                       VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_DST_BIT |
                           VK_IMAGE_USAGE_TRANSFER_SRC_BIT,
                       slot.inputCopy, slot.inputCopyMem)) {
            return false;
        }
        for (uint32_t i = 0; i + 1 < g.multiplier && i < kMaxOutputs; ++i) {
            if (!makeImage(VK_FORMAT_R8G8B8A8_UNORM, g.width, g.height,
                           VK_IMAGE_USAGE_STORAGE_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT,
                           slot.outputs[i], slot.outputMems[i])) {
                return false;
            }
        }
        slot.outputsInit = false;
    }
    return true;
}

bool createSwapchain() {
    destroySwapchain();
    if (!g.curWin || !g.instance || !g.device || g.deviceLost.load()) return false;
    VkAndroidSurfaceCreateInfoKHR sci{VK_STRUCTURE_TYPE_ANDROID_SURFACE_CREATE_INFO_KHR};
    sci.window = g.curWin;
    VkResult rc = g.pCreateAndroidSurface(g.instance, &sci, nullptr, &g.surface);
    if (rc != VK_SUCCESS) {
        LOGE("vkCreateAndroidSurfaceKHR failed rc=%d", (int)rc);
        return false;
    }
    VkBool32 present = VK_FALSE;
    rc = g.pSurfaceSupport(g.gpu, g.queueFamily, g.surface, &present);
    if (rc != VK_SUCCESS || !present) {
        LOGE("queue family %u cannot present rc=%d present=%d", g.queueFamily, (int)rc, (int)present);
        destroySwapchain();
        return false;
    }
    VkSurfaceCapabilitiesKHR caps{};
    g.pSurfaceCaps(g.gpu, g.surface, &caps);
    uint32_t fmtCount = 0;
    g.pSurfaceFormats(g.gpu, g.surface, &fmtCount, nullptr);
    std::vector<VkSurfaceFormatKHR> fmts(fmtCount);
    if (fmtCount) g.pSurfaceFormats(g.gpu, g.surface, &fmtCount, fmts.data());
    VkSurfaceFormatKHR chosen{VK_FORMAT_R8G8B8A8_UNORM, VK_COLOR_SPACE_SRGB_NONLINEAR_KHR};
    bool found = false;
    for (const auto &f : fmts) {
        if (f.format == VK_FORMAT_R8G8B8A8_UNORM) {
            chosen = f;
            found = true;
            break;
        }
    }
    if (!found) {
        for (const auto &f : fmts) {
            if (f.format == VK_FORMAT_R8G8B8A8_SRGB) {
                chosen = f;
                found = true;
                break;
            }
        }
    }
    if (!found && !fmts.empty()) chosen = fmts.front();
    uint32_t imageCount = caps.minImageCount + 1;
    if (caps.maxImageCount && imageCount > caps.maxImageCount) imageCount = caps.maxImageCount;
    if (imageCount < 2) imageCount = 2;
    VkExtent2D extent = caps.currentExtent;
    if (extent.width == 0 || extent.width == UINT32_MAX) extent.width = g.curW ? g.curW : 1920;
    if (extent.height == 0 || extent.height == UINT32_MAX) extent.height = g.curH ? g.curH : 1080;
    if (!(caps.supportedUsageFlags & VK_IMAGE_USAGE_TRANSFER_DST_BIT)) {
        LOGE("surface lacks TRANSFER_DST");
        destroySwapchain();
        return false;
    }
    VkSwapchainCreateInfoKHR swci{VK_STRUCTURE_TYPE_SWAPCHAIN_CREATE_INFO_KHR};
    swci.surface = g.surface;
    swci.minImageCount = imageCount;
    swci.imageFormat = chosen.format;
    swci.imageColorSpace = chosen.colorSpace;
    swci.imageExtent = extent;
    swci.imageArrayLayers = 1;
    swci.imageUsage = VK_IMAGE_USAGE_TRANSFER_DST_BIT;
    swci.imageSharingMode = VK_SHARING_MODE_EXCLUSIVE;
    swci.preTransform = VK_SURFACE_TRANSFORM_IDENTITY_BIT_KHR;
    if (!(caps.supportedTransforms & swci.preTransform)) {
        swci.preTransform = caps.currentTransform;
    }
    swci.compositeAlpha = VK_COMPOSITE_ALPHA_OPAQUE_BIT_KHR;
    swci.presentMode = VK_PRESENT_MODE_FIFO_KHR;
    swci.clipped = VK_TRUE;
    rc = g.pCreateSwapchain(g.device, &swci, nullptr, &g.swapchain);
    if (rc != VK_SUCCESS) {
        LOGE("vkCreateSwapchainKHR failed rc=%d", (int)rc);
        destroySwapchain();
        return false;
    }
    uint32_t realCount = 0;
    g.pGetSwapchainImages(g.device, g.swapchain, &realCount, nullptr);
    g.swapImages.resize(realCount);
    g.pGetSwapchainImages(g.device, g.swapchain, &realCount, g.swapImages.data());
    VkSemaphoreCreateInfo semci{VK_STRUCTURE_TYPE_SEMAPHORE_CREATE_INFO};
    if (vkCreateSemaphore(g.device, &semci, nullptr, &g.acquireSem) != VK_SUCCESS) {
        destroySwapchain();
        return false;
    }
    g.renderSems.resize(realCount, VK_NULL_HANDLE);
    for (auto &s : g.renderSems) {
        if (vkCreateSemaphore(g.device, &semci, nullptr, &s) != VK_SUCCESS) {
            destroySwapchain();
            return false;
        }
    }
    g.swapExtent = extent;
    g.swapFormat = chosen.format;
    g.swapTransform = swci.preTransform;
    g.currentTransform = caps.currentTransform;
    g.swapOutOfDate = false;
    LOGI("swapchain=%ux%u fmt=%d images=%u", extent.width, extent.height, (int)chosen.format, realCount);
    return true;
}

void applyPendingSurfaceIfNeeded() {
    ANativeWindow *newWin = nullptr;
    uint32_t newW = 0, newH = 0;
    uint64_t newGen = 0;
    {
        std::lock_guard<std::mutex> lk(g.mu);
        if (g.pendingGen == g.curGen) return;
        newGen = g.pendingGen;
        newWin = g.pendingWin;
        newW = g.pendingW;
        newH = g.pendingH;
        g.pendingWin = nullptr;
        g.pendingW = g.pendingH = 0;
    }
    destroySwapchain();
    {
        std::lock_guard<std::mutex> lk(g.mu);
        if (g.curWin) {
            ANativeWindow_release(g.curWin);
            g.curWin = nullptr;
        }
        g.curWin = newWin;
        g.curW = newW;
        g.curH = newH;
        g.curGen = newGen;
    }
    if (newWin) {
        if (!createSwapchain()) {
            std::lock_guard<std::mutex> lk(g.mu);
            if (g.curWin == newWin) {
                ANativeWindow_release(g.curWin);
                g.curWin = nullptr;
                g.hasLastSet = false;
                g.lastSetWin = nullptr;
            }
        }
    }
}

bool importAhb(AHardwareBuffer *ahb, ImportedAhb &out) {
    out = {};
    if (!ahb || !g.pGetAhbProps) return false;
    AHardwareBuffer_Desc desc{};
    AHardwareBuffer_describe(ahb, &desc);
    VkAndroidHardwareBufferPropertiesANDROID props{};
    props.sType = VK_STRUCTURE_TYPE_ANDROID_HARDWARE_BUFFER_PROPERTIES_ANDROID;
    VkAndroidHardwareBufferFormatPropertiesANDROID fmtProps{};
    fmtProps.sType = VK_STRUCTURE_TYPE_ANDROID_HARDWARE_BUFFER_FORMAT_PROPERTIES_ANDROID;
    props.pNext = &fmtProps;
    VkResult rc = g.pGetAhbProps(g.device, ahb, &props);
    if (rc != VK_SUCCESS) return false;
    VkFormat fmt = fmtProps.format;
    if (fmt == VK_FORMAT_UNDEFINED) {
        switch (desc.format) {
            case AHARDWAREBUFFER_FORMAT_R8G8B8A8_UNORM:
            case AHARDWAREBUFFER_FORMAT_R8G8B8X8_UNORM:
                fmt = VK_FORMAT_R8G8B8A8_UNORM;
                break;
            case AHARDWAREBUFFER_FORMAT_R8G8B8_UNORM:
                fmt = VK_FORMAT_R8G8B8_UNORM;
                break;
            default:
                return false;
        }
    }
    if (fmt != VK_FORMAT_R8G8B8A8_UNORM && fmt != VK_FORMAT_R8G8B8A8_SRGB) return false;
    VkExternalMemoryImageCreateInfo ext{VK_STRUCTURE_TYPE_EXTERNAL_MEMORY_IMAGE_CREATE_INFO};
    ext.handleTypes = VK_EXTERNAL_MEMORY_HANDLE_TYPE_ANDROID_HARDWARE_BUFFER_BIT_ANDROID;
    VkImageCreateInfo ci{VK_STRUCTURE_TYPE_IMAGE_CREATE_INFO};
    ci.pNext = &ext;
    ci.imageType = VK_IMAGE_TYPE_2D;
    ci.format = fmt;
    ci.extent = {desc.width, desc.height, 1};
    ci.mipLevels = 1;
    ci.arrayLayers = 1;
    ci.samples = VK_SAMPLE_COUNT_1_BIT;
    ci.tiling = VK_IMAGE_TILING_OPTIMAL;
    ci.usage = VK_IMAGE_USAGE_SAMPLED_BIT | VK_IMAGE_USAGE_TRANSFER_SRC_BIT;
    ci.sharingMode = VK_SHARING_MODE_EXCLUSIVE;
    ci.initialLayout = VK_IMAGE_LAYOUT_UNDEFINED;
    rc = vkCreateImage(g.device, &ci, nullptr, &out.image);
    if (rc != VK_SUCCESS) {
        out = {};
        return false;
    }
    VkMemoryDedicatedAllocateInfo dedicated{VK_STRUCTURE_TYPE_MEMORY_DEDICATED_ALLOCATE_INFO};
    dedicated.image = out.image;
    VkImportAndroidHardwareBufferInfoANDROID import{
        VK_STRUCTURE_TYPE_IMPORT_ANDROID_HARDWARE_BUFFER_INFO_ANDROID};
    import.pNext = &dedicated;
    import.buffer = ahb;
    uint32_t type = findMemoryType(props.memoryTypeBits, VK_MEMORY_PROPERTY_DEVICE_LOCAL_BIT);
    if (type == UINT32_MAX) {
        vkDestroyImage(g.device, out.image, nullptr);
        out = {};
        return false;
    }
    VkMemoryAllocateInfo ai{VK_STRUCTURE_TYPE_MEMORY_ALLOCATE_INFO};
    ai.pNext = &import;
    ai.allocationSize = props.allocationSize;
    ai.memoryTypeIndex = type;
    rc = vkAllocateMemory(g.device, &ai, nullptr, &out.memory);
    if (rc != VK_SUCCESS) {
        vkDestroyImage(g.device, out.image, nullptr);
        out = {};
        return false;
    }
    rc = vkBindImageMemory(g.device, out.image, out.memory, 0);
    if (rc != VK_SUCCESS) {
        vkFreeMemory(g.device, out.memory, nullptr);
        vkDestroyImage(g.device, out.image, nullptr);
        out = {};
        return false;
    }
    out.format = fmt;
    out.width = desc.width;
    out.height = desc.height;
    g.lastAhbW = desc.width;
    g.lastAhbH = desc.height;
    return true;
}

void destroyImported(ImportedAhb &imp) {
    if (imp.memory) vkFreeMemory(g.device, imp.memory, nullptr);
    if (imp.image) vkDestroyImage(g.device, imp.image, nullptr);
    imp = {};
}

uint64_t ahbCacheKey(AHardwareBuffer *ahb, bool &usedId) {
    if (!g.ahbGetIdResolved) {
        g.ahbGetIdResolved = true;
        g.pAhbGetId = reinterpret_cast<AhbGetIdFn>(dlsym(RTLD_DEFAULT, "AHardwareBuffer_getId"));
    }
    if (g.pAhbGetId) {
        uint64_t id = 0;
        if (g.pAhbGetId(ahb, &id) == 0 && id != 0) {
            usedId = true;
            return id;
        }
    }
    usedId = false;
    return reinterpret_cast<uint64_t>(ahb);
}

// 复用 ImageReader 5 缓冲环的 Vulkan 外部内存导入结果，避免每帧重复 vkCreateImage/vkAllocateMemory/vkDestroyImage。
bool acquireImportedAhb(AHardwareBuffer *ahb, ImportedAhb &out) {
    out = {};
    if (!ahb || !g.pGetAhbProps) return false;
    AHardwareBuffer_Desc desc{};
    AHardwareBuffer_describe(ahb, &desc);
    bool usedId = false;
    uint64_t key = ahbCacheKey(ahb, usedId);

    for (auto &e : g.ahbCache) {
        if (e.key == key && e.imp.width == desc.width && e.imp.height == desc.height) {
            e.lastUse = ++g.ahbCacheTick;
            out = e.imp;
            g.lastAhbW = desc.width;
            g.lastAhbH = desc.height;
            return true;
        }
    }
    // 淘汰前确保 hash 与 cmdA 均已空闲（调用方已等待 fenceA）
    if (g.fenceHashInFlight && !waitFence(g.fenceHash, g.fenceHashInFlight)) {
        return false;
    }
    // 同 key 但尺寸改变，先释放旧条目
    for (auto it = g.ahbCache.begin(); it != g.ahbCache.end(); ) {
        if (it->key == key) {
            destroyImported(it->imp);
            if (it->ahbRef) AHardwareBuffer_release(it->ahbRef);
            it = g.ahbCache.erase(it);
        } else {
            ++it;
        }
    }
    ImportedAhb fresh;
    if (!importAhb(ahb, fresh)) return false;

    if (g.ahbCache.size() >= kAhbCacheMax) {
        auto victim = std::min_element(g.ahbCache.begin(), g.ahbCache.end(),
            [](const AhbCacheEntry &a, const AhbCacheEntry &b) { return a.lastUse < b.lastUse; });
        if (victim != g.ahbCache.end()) {
            destroyImported(victim->imp);
            if (victim->ahbRef) AHardwareBuffer_release(victim->ahbRef);
            g.ahbCache.erase(victim);
        }
    }
    AhbCacheEntry entry{};
    entry.key = key;
    if (!usedId) {
        AHardwareBuffer_acquire(ahb);
        entry.ahbRef = ahb;
    }
    entry.imp = fresh;
    entry.lastUse = ++g.ahbCacheTick;
    g.ahbCache.push_back(entry);
    out = fresh;
    return true;
}

bool presentImage(VkImage src, bool srcIsOutput) {
    if (g.deviceLost.load()) return false;
    // 若上一帧 fenceB 尚未完成，绝不复位 cmdB / fenceB
    if (!waitFence(g.fenceB, g.fenceBInFlight)) return false;

    if (g.swapchain == VK_NULL_HANDLE || g.swapOutOfDate) {
        if (!createSwapchain()) return false;
    }
    if (g.swapchain == VK_NULL_HANDLE || g.swapImages.empty()) return false;

    uint32_t idx = 0;
    VkResult ar = g.pAcquireNextImage(g.device, g.swapchain, 500'000'000ULL, g.acquireSem,
                                      VK_NULL_HANDLE, &idx);
    if (ar == VK_ERROR_OUT_OF_DATE_KHR) {
        if (!createSwapchain()) return false;
        ar = g.pAcquireNextImage(g.device, g.swapchain, 500'000'000ULL, g.acquireSem,
                                 VK_NULL_HANDLE, &idx);
    }
    if (ar != VK_SUCCESS && ar != VK_SUBOPTIMAL_KHR) {
        if (ar == VK_ERROR_DEVICE_LOST) g.deviceLost.store(true);
        if (ar == VK_ERROR_OUT_OF_DATE_KHR) g.swapOutOfDate = true;
        return false;
    }
    if (idx >= g.swapImages.size()) {
        g.swapOutOfDate = true;
        return false;
    }

    if (vkResetCommandBuffer(g.cmdB, 0) != VK_SUCCESS) {
        g.swapOutOfDate = true;
        return false;
    }
    VkCommandBufferBeginInfo bi{VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
    bi.flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT;
    if (vkBeginCommandBuffer(g.cmdB, &bi) != VK_SUCCESS) {
        g.swapOutOfDate = true;
        return false;
    }

    VkImageLayout oldLayout = srcIsOutput ? VK_IMAGE_LAYOUT_GENERAL
                                          : VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL;
    VkAccessFlags srcAccess = srcIsOutput ? VK_ACCESS_SHADER_WRITE_BIT
                                          : VK_ACCESS_SHADER_READ_BIT;
    barrier(g.cmdB, src, oldLayout, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, srcAccess,
            VK_ACCESS_TRANSFER_READ_BIT, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT,
            VK_PIPELINE_STAGE_TRANSFER_BIT);
    barrier(g.cmdB, g.swapImages[idx], VK_IMAGE_LAYOUT_UNDEFINED,
            VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 0, VK_ACCESS_TRANSFER_WRITE_BIT,
            VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT);

    if (g.width == g.swapExtent.width && g.height == g.swapExtent.height) {
        VkImageCopy region{};
        region.srcSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
        region.dstSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
        region.extent = {g.width, g.height, 1};
        vkCmdCopyImage(g.cmdB, src, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, g.swapImages[idx],
                       VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1, &region);
    } else {
        VkImageBlit region{};
        region.srcSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
        region.srcOffsets[1] = {(int32_t)g.width, (int32_t)g.height, 1};
        region.dstSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
        region.dstOffsets[1] = {(int32_t)g.swapExtent.width, (int32_t)g.swapExtent.height, 1};
        vkCmdBlitImage(g.cmdB, src, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, g.swapImages[idx],
                       VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1, &region, VK_FILTER_LINEAR);
    }

    barrier(g.cmdB, src, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, oldLayout, VK_ACCESS_TRANSFER_READ_BIT,
            0, VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT);
    barrier(g.cmdB, g.swapImages[idx], VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
            VK_IMAGE_LAYOUT_PRESENT_SRC_KHR, VK_ACCESS_TRANSFER_WRITE_BIT, 0,
            VK_PIPELINE_STAGE_TRANSFER_BIT, VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT);
    if (vkEndCommandBuffer(g.cmdB) != VK_SUCCESS) {
        g.swapOutOfDate = true;
        return false;
    }

    VkPipelineStageFlags waitStage = VK_PIPELINE_STAGE_TRANSFER_BIT;
    VkSubmitInfo si{VK_STRUCTURE_TYPE_SUBMIT_INFO};
    si.waitSemaphoreCount = 1;
    si.pWaitSemaphores = &g.acquireSem;
    si.pWaitDstStageMask = &waitStage;
    si.commandBufferCount = 1;
    si.pCommandBuffers = &g.cmdB;
    si.signalSemaphoreCount = 1;
    si.pSignalSemaphores = &g.renderSems[idx];
    VkResult pr = VK_ERROR_UNKNOWN;
    {
        std::lock_guard<std::mutex> qlk(g.queueMu);
        vkResetFences(g.device, 1, &g.fenceB);
        VkResult sr = vkQueueSubmit(g.queue, 1, &si, g.fenceB);
        if (sr != VK_SUCCESS) {
            if (sr == VK_ERROR_DEVICE_LOST) g.deviceLost.store(true);
            g.swapOutOfDate = true;
            LOGW("present submit failed rc=%d", (int)sr);
            return false;
        }
        g.fenceBInFlight = true;
        VkPresentInfoKHR pi{VK_STRUCTURE_TYPE_PRESENT_INFO_KHR};
        pi.waitSemaphoreCount = 1;
        pi.pWaitSemaphores = &g.renderSems[idx];
        pi.swapchainCount = 1;
        pi.pSwapchains = &g.swapchain;
        pi.pImageIndices = &idx;
        pr = g.pQueuePresent(g.queue, &pi);
    }
    if (pr == VK_ERROR_DEVICE_LOST) {
        g.deviceLost.store(true);
    } else if (pr == VK_ERROR_OUT_OF_DATE_KHR || pr == VK_SUBOPTIMAL_KHR) {
        g.swapOutOfDate = true;
    } else if (pr != VK_SUCCESS) {
        LOGW("vkQueuePresentKHR rc=%d", (int)pr);
    }
    // 入口处的 waitFence(g.fenceB) 已保证上一帧 cmdB 完成后才会复用，此处无需末尾同步等待 GPU
    if (pr == VK_SUCCESS || pr == VK_SUBOPTIMAL_KHR) {
        g.postedCount.fetch_add(1);
        return true;
    }
    return false;
}

void releaseFrame(Frame &f) {
    if (f.ahb) {
        AHardwareBuffer_release(f.ahb);
        f.ahb = nullptr;
    }
}

void recordFrameStats(double qMs, double lMs) {
    auto nowNs = (int64_t)std::chrono::duration_cast<std::chrono::nanoseconds>(
        std::chrono::steady_clock::now().time_since_epoch()).count();
    std::lock_guard<std::mutex> lk(g.statMu);
    if (g.statWindowStartNs == 0) g.statWindowStartNs = nowNs;
    g.windowQueueSumMs += qMs;
    g.windowLatencySumMs += lMs;
    g.windowFrames++;
    if (nowNs - g.statWindowStartNs >= 1'000'000'000LL && g.windowFrames > 0) {
        g.queueMs = g.windowQueueSumMs / (double)g.windowFrames;
        g.latencyMs = g.windowLatencySumMs / (double)g.windowFrames;
        g.windowQueueSumMs = 0.0;
        g.windowLatencySumMs = 0.0;
        g.windowFrames = 0;
        g.statWindowStartNs = nowNs;
    }
}

int acquireSlot() {
    std::unique_lock<std::mutex> lk(g.presentMu);
    int idx = -1;
    g.presentCv.wait(lk, [&] {
        if (g.presentStop) return true;
        for (int i = 0; i < kMaxSlots; ++i) {
            if (!g.slots[i].inUse) {
                idx = i;
                return true;
            }
        }
        return false;
    });
    if (g.presentStop || idx < 0) return -1;
    g.slots[idx].inUse = true;
    return idx;
}

void releaseSlot(int idx) {
    {
        std::lock_guard<std::mutex> lk(g.presentMu);
        if (idx >= 0 && idx < kMaxSlots) g.slots[idx].inUse = false;
    }
    g.presentCv.notify_all();
}

void enqueueSlot(int idx) {
    {
        std::lock_guard<std::mutex> lk(g.presentMu);
        if (!g.presentStop) {
            g.presentQueue.push_back(idx);
        } else if (idx >= 0 && idx < kMaxSlots) {
            g.slots[idx].inUse = false;
        }
    }
    g.presentCv.notify_all();
}

// 纯 GPU 16x9 缩略比对（仅在 workerLoop 内执行，复用 commandPoolA）。
// 成功返回 true 时，imp.image 已从 EXTERNAL 迁移至 TRANSFER_SRC_OPTIMAL 并由 g.queueFamily 持有。
bool checkGpuDuplicateFrame(const ImportedAhb &imp, bool &isDup) {
    isDup = false;
    if (!g.hashImg || !g.hashBuf || !g.hashBufMapped) return false;
    if (!waitFence(g.fenceHash, g.fenceHashInFlight)) return false;
    if (vkResetCommandBuffer(g.cmdHash, 0) != VK_SUCCESS) return false;
    VkCommandBufferBeginInfo bi{VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
    bi.flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT;
    if (vkBeginCommandBuffer(g.cmdHash, &bi) != VK_SUCCESS) return false;

    barrier(g.cmdHash, g.hashImg, VK_IMAGE_LAYOUT_UNDEFINED,
            VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 0, VK_ACCESS_TRANSFER_WRITE_BIT,
            VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT);
    barrier(g.cmdHash, imp.image, VK_IMAGE_LAYOUT_UNDEFINED,
            VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, 0, VK_ACCESS_TRANSFER_READ_BIT,
            VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT,
            VK_QUEUE_FAMILY_EXTERNAL, g.queueFamily);
    VkImageBlit blit{};
    blit.srcSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
    blit.srcOffsets[1] = {(int32_t)imp.width, (int32_t)imp.height, 1};
    blit.dstSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
    blit.dstOffsets[1] = {(int32_t)kHashW, (int32_t)kHashH, 1};
    vkCmdBlitImage(g.cmdHash, imp.image, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, g.hashImg,
                   VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1, &blit, VK_FILTER_LINEAR);
    barrier(g.cmdHash, g.hashImg, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
            VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, VK_ACCESS_TRANSFER_WRITE_BIT,
            VK_ACCESS_TRANSFER_READ_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT,
            VK_PIPELINE_STAGE_TRANSFER_BIT);
    VkBufferImageCopy copy{};
    copy.imageSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
    copy.imageExtent = {kHashW, kHashH, 1};
    vkCmdCopyImageToBuffer(g.cmdHash, g.hashImg, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
                           g.hashBuf, 1, &copy);
    if (vkEndCommandBuffer(g.cmdHash) != VK_SUCCESS) return false;

    VkSubmitInfo si{VK_STRUCTURE_TYPE_SUBMIT_INFO};
    si.commandBufferCount = 1;
    si.pCommandBuffers = &g.cmdHash;
    VkResult sr = VK_ERROR_UNKNOWN;
    {
        std::lock_guard<std::mutex> qlk(g.queueMu);
        vkResetFences(g.device, 1, &g.fenceHash);
        sr = vkQueueSubmit(g.queue, 1, &si, g.fenceHash);
        if (sr == VK_SUCCESS) g.fenceHashInFlight = true;
    }
    if (sr != VK_SUCCESS) {
        if (sr == VK_ERROR_DEVICE_LOST) g.deviceLost.store(true);
        return false;
    }
    if (!waitFence(g.fenceHash, g.fenceHashInFlight)) return false;

    const auto *px = static_cast<const uint8_t *>(g.hashBufMapped);
    std::array<uint8_t, kHashCells> cur{};
    uint32_t sum = 0;
    uint32_t maxDiff = 0;
    for (uint32_t i = 0; i < kHashCells; ++i) {
        const uint8_t *p = px + i * 4u;
        uint8_t y = (uint8_t)(((uint32_t)p[0] * 77u + (uint32_t)p[1] * 150u +
                               (uint32_t)p[2] * 29u) >> 8);
        cur[i] = y;
        if (g.havePrevLuma) {
            uint32_t d = (uint32_t)std::abs((int)y - (int)g.prevLuma[i]);
            sum += d;
            if (d > maxDiff) maxDiff = d;
        }
    }
    if (g.havePrevLuma && (int)(sum / kHashCells) <= kDupMeanTh &&
        (int)maxDiff <= kDupBlockTh && g.dupStreak < kDupMaxStreak) {
        g.dupStreak++;
        g.skippedDupCount.fetch_add(1);
        isDup = true;
    } else {
        g.prevLuma = cur;
        g.havePrevLuma = true;
        g.dupStreak = 0;
        g.uniqueCount.fetch_add(1);
        isDup = false;
    }
    return true;
}

void updateRuntimeDiag() {
    char buf[320];
    snprintf(buf, sizeof(buf),
             "FXFG-host %ux%u mult=%u swap=%ux%u ahb=%ux%u gen=%llu post=%llu uniq=%llu skip=%llu",
             g.width, g.height, g.multiplier, g.swapExtent.width, g.swapExtent.height,
             g.lastAhbW.load(), g.lastAhbH.load(),
             (unsigned long long)g.generatedCount.load(),
             (unsigned long long)g.postedCount.load(),
             (unsigned long long)g.uniqueCount.load(),
             (unsigned long long)g.skippedDupCount.load());
    g.setDiag(buf);
}

void processFrame(Frame f) {
    if (g.deviceLost.load()) {
        releaseFrame(f);
        return;
    }
    // 严格确保上一帧 cmdA/fenceA 已完成，绝不复位仍在执行的命令缓冲
    if (!waitFence(g.fenceA, g.fenceAInFlight)) {
        releaseFrame(f);
        return;
    }
    ImportedAhb imp;
    if (!acquireImportedAhb(f.ahb, imp)) {
        releaseFrame(f);
        return;
    }

    const bool bypassed = g.bypass.load(std::memory_order_relaxed);
    bool impAcquired = false;
    if (!bypassed) {
        bool isDup = false;
        impAcquired = checkGpuDuplicateFrame(imp, isDup);
        if (impAcquired && isDup) {
            if (f.timestampNs > 0) {
                g.haveSourceTs = true;
                g.lastSourceTs = f.timestampNs;
            }
            releaseFrame(f);
            return;
        }
    }

    int slotIdx = acquireSlot();
    if (slotIdx < 0) {
        releaseFrame(f);
        return;
    }
    auto start = std::chrono::steady_clock::now();
    int64_t startNs = (int64_t)std::chrono::duration_cast<std::chrono::nanoseconds>(
        start.time_since_epoch()).count();
    double queueMs = 0.0;
    if (f.pushNs > 0) {
        queueMs = std::chrono::duration<double, std::milli>(
            start - std::chrono::steady_clock::time_point(std::chrono::nanoseconds(f.pushNs))).count();
        if (queueMs < 0.0) queueMs = 0.0;
    }
    FrameSlot &slot = g.slots[slotIdx];
    slot.bypass = bypassed;
    slot.multiplier = g.multiplier;
    slot.validMask = 0;
    slot.spacingNs = 16'666'667LL;
    slot.startNs = startNs;
    slot.pushNs = f.pushNs;
    slot.queueMs = queueMs;
    slot.serial = 0;

    if (vkResetCommandBuffer(g.cmdA, 0) != VK_SUCCESS) {
        releaseSlot(slotIdx);
        releaseFrame(f);
        return;
    }
    VkCommandBufferBeginInfo bi{VK_STRUCTURE_TYPE_COMMAND_BUFFER_BEGIN_INFO};
    bi.flags = VK_COMMAND_BUFFER_USAGE_ONE_TIME_SUBMIT_BIT;
    if (vkBeginCommandBuffer(g.cmdA, &bi) != VK_SUCCESS) {
        releaseSlot(slotIdx);
        releaseFrame(f);
        return;
    }

    barrier(g.cmdA, slot.inputCopy, VK_IMAGE_LAYOUT_UNDEFINED,
            VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 0, VK_ACCESS_TRANSFER_WRITE_BIT,
            VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT);
    if (!impAcquired) {
        barrier(g.cmdA, imp.image, VK_IMAGE_LAYOUT_UNDEFINED, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL,
                0, VK_ACCESS_TRANSFER_READ_BIT, VK_PIPELINE_STAGE_TOP_OF_PIPE_BIT,
                VK_PIPELINE_STAGE_TRANSFER_BIT, VK_QUEUE_FAMILY_EXTERNAL, g.queueFamily);
    }
    VkImageBlit region{};
    region.srcSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
    region.srcOffsets[1] = {(int32_t)imp.width, (int32_t)imp.height, 1};
    region.dstSubresource = {VK_IMAGE_ASPECT_COLOR_BIT, 0, 0, 1};
    region.dstOffsets[1] = {(int32_t)g.width, (int32_t)g.height, 1};
    vkCmdBlitImage(g.cmdA, imp.image, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, slot.inputCopy,
                   VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL, 1, &region, VK_FILTER_LINEAR);
    barrier(g.cmdA, imp.image, VK_IMAGE_LAYOUT_TRANSFER_SRC_OPTIMAL, VK_IMAGE_LAYOUT_GENERAL,
            VK_ACCESS_TRANSFER_READ_BIT, 0, VK_PIPELINE_STAGE_TRANSFER_BIT,
            VK_PIPELINE_STAGE_BOTTOM_OF_PIPE_BIT, g.queueFamily, VK_QUEUE_FAMILY_EXTERNAL);
    barrier(g.cmdA, slot.inputCopy, VK_IMAGE_LAYOUT_TRANSFER_DST_OPTIMAL,
            VK_IMAGE_LAYOUT_SHADER_READ_ONLY_OPTIMAL, VK_ACCESS_TRANSFER_WRITE_BIT,
            VK_ACCESS_SHADER_READ_BIT, VK_PIPELINE_STAGE_TRANSFER_BIT,
            VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT);

    int64_t rawTs = f.timestampNs;
    bool resetBefore = false;
    if (rawTs > 0) {
        if (!g.haveSourceTs) {
            g.haveSourceTs = true;
            g.lastSourceTs = rawTs;
        } else {
            int64_t delta = rawTs - g.lastSourceTs;
            if (delta <= 0 || delta > 500'000'000LL) resetBefore = true;
        }
    }

    bool recorded = false;
    uint32_t validMask = 0;
    // bypass 时跳过 Frayxel 光流与融合计算，直接拷输入帧上屏以节省功耗（暂停/拖动/非 1x 自动触发）
    if (!bypassed) {
        if (g.wasBypassed) {
            resetBefore = true;
            g.wasBypassed = false;
        }
        for (uint32_t i = 0; i + 1 < g.multiplier && i < kMaxOutputs; ++i) {
            barrier(g.cmdA, slot.outputs[i],
                    slot.outputsInit ? VK_IMAGE_LAYOUT_GENERAL : VK_IMAGE_LAYOUT_UNDEFINED,
                    VK_IMAGE_LAYOUT_GENERAL, 0, VK_ACCESS_SHADER_WRITE_BIT,
                    VK_PIPELINE_STAGE_ALL_COMMANDS_BIT, VK_PIPELINE_STAGE_COMPUTE_SHADER_BIT);
        }
        uint64_t ts = ++g.fxTimestamp;
        FxRtInputVk in{};
        in.structSize = sizeof(in);
        in.flags = resetBefore ? FXRT_RESET_BEFORE : 0;
        in.multiplier = g.multiplier;
        in.outputMask = (1u << (g.multiplier - 1)) - 1u;
        in.frameId = ++g.frameId;
        in.timestampNs = ts;
        in.slot = 0;
        in.width = g.width;
        in.height = g.height;
        in.format = VK_FORMAT_R8G8B8A8_UNORM;
        in.commands = g.cmdA;
        in.current = slot.inputCopy;
        for (uint32_t i = 0; i + 1 < g.multiplier && i < kMaxOutputs; ++i) {
            in.outputs[i] = slot.outputs[i];
        }
        FxRtResult result{};
        result.structSize = sizeof(result);
        int32_t rrc = g.api.record(g.stream, &in, &result);
        recorded = rrc == FXRT_OK || rrc == FXRT_WARMUP || rrc == FXRT_HISTORY_ONLY;
        if (!recorded) {
            LOGW("Frayxel record failed rc=%d err=%s", (int)rrc,
                 g.api.lastError ? g.api.lastError() : "");
        } else {
            validMask = rrc == FXRT_WARMUP ? 0u : result.validMask;
        }
        slot.outputsInit = true;
    } else {
        g.wasBypassed = true;
    }

    if (vkEndCommandBuffer(g.cmdA) != VK_SUCCESS) {
        if (recorded) g.api.cancel(g.stream, 0);
        releaseSlot(slotIdx);
        releaseFrame(f);
        return;
    }

    VkSubmitInfo sub{VK_STRUCTURE_TYPE_SUBMIT_INFO};
    sub.commandBufferCount = 1;
    sub.pCommandBuffers = &g.cmdA;
    VkResult sr = VK_ERROR_UNKNOWN;
    {
        std::lock_guard<std::mutex> qlk(g.queueMu);
        vkResetFences(g.device, 1, &g.fenceA);
        sr = vkQueueSubmit(g.queue, 1, &sub, g.fenceA);
        if (sr == VK_SUCCESS) g.fenceAInFlight = true;
    }
    bool submitted = false;
    bool retired = false;
    if (sr == VK_SUCCESS) {
        if (recorded) {
            int32_t s = g.api.submitted(g.stream, 0, g.fenceA);
            if (s == FXRT_OK) submitted = true;
            else {
                LOGW("Frayxel submitted failed rc=%d", (int)s);
                g.api.cancel(g.stream, 0);
            }
        }
        if (!waitFence(g.fenceA, g.fenceAInFlight)) {
            submitted = false;
            validMask = 0;
        } else if (submitted) {
            int backoffMs = 1;
            int waitedMs = 0;
            for (;;) {
                int32_t rr = g.api.retire(g.stream, 0);
                if (rr == FXRT_OK) {
                    retired = true;
                    break;
                }
                if (rr != FXRT_NOT_READY) {
                    LOGW("Frayxel retire failed rc=%d", (int)rr);
                    validMask = 0;
                    break;
                }
                if (waitedMs >= 200) break;
                std::this_thread::sleep_for(std::chrono::milliseconds(backoffMs));
                waitedMs += backoffMs;
                if (backoffMs < 4) backoffMs *= 2;
            }
        }
    } else {
        if (sr == VK_ERROR_DEVICE_LOST) g.deviceLost.store(true);
        LOGW("vkQueueSubmit(cmdA) rc=%d", (int)sr);
        if (recorded) g.api.cancel(g.stream, 0);
        validMask = 0;
    }
    if (!submitted) validMask = 0;
    if (retired && g.gpuTiming && g.api.pollTiming) {
        FxRtTiming t{};
        t.structSize = sizeof(t);
        while (g.api.pollTiming(g.stream, &t) == FXRT_OK) {
            std::lock_guard<std::mutex> lk(g.statMu);
            g.flowMs = t.flowMs;
            g.fusionMs = t.fusionMs;
        }
    }
    releaseFrame(f);

    int64_t intervalNs = 16'666'667LL;
    bool haveRaw = rawTs > 0;
    if (haveRaw && g.haveSourceTs) {
        int64_t delta = rawTs - g.lastSourceTs;
        if (delta >= 3'000'000LL && delta <= 50'000'000LL) intervalNs = delta;
        else if (delta > 50'000'000LL) intervalNs = 16'666'667LL;
    }
    if (haveRaw) g.lastSourceTs = rawTs;

    int64_t spacing = intervalNs / (int64_t)g.multiplier;
    if (spacing < 1'000'000LL) spacing = 1'000'000LL;
    slot.spacingNs = spacing;
    if (slot.bypass) validMask = 0;
    slot.validMask = validMask;
    slot.serial = g.frameId;
    enqueueSlot(slotIdx);
}

void presenterLoop() {
    pthread_setname_np(pthread_self(), "fxfg-present");
    for (;;) {
        int idx = -1;
        {
            std::unique_lock<std::mutex> lk(g.presentMu);
            g.presentCv.wait(lk, [&] {
                return g.presentStop || !g.presentQueue.empty() ||
                       g.surfaceDirty.load(std::memory_order_acquire);
            });
            if (g.presentStop) break;
            if (!g.presentQueue.empty()) {
                idx = g.presentQueue.front();
                g.presentQueue.pop_front();
            }
        }
        g.surfaceDirty.store(false, std::memory_order_release);
        if (idx < 0) {
            applyPendingSurfaceIfNeeded();
            continue;
        }
        applyPendingSurfaceIfNeeded();
        FrameSlot &slot = g.slots[idx];
        if (g.curWin && !g.deviceLost.load()) {
            auto baseTime = std::chrono::steady_clock::time_point(
                std::chrono::nanoseconds(slot.startNs));
            auto spacing = std::chrono::nanoseconds(slot.spacingNs);
            auto deadline = baseTime + spacing;
            auto now = std::chrono::steady_clock::now();
            if (deadline < now) deadline = now;
            uint32_t interCount = 0;
            if (slot.validMask && !g.bypass.load(std::memory_order_relaxed)) {
                for (uint32_t j = 0; j + 1 < slot.multiplier && j < kMaxOutputs; ++j) {
                    if (!(slot.validMask & (1u << j))) continue;
                    std::this_thread::sleep_until(deadline);
                    if (presentImage(slot.outputs[j], true)) {
                        g.generatedCount.fetch_add(1);
                    }
                    ++interCount;
                    deadline += spacing;
                }
                if (interCount > 0) std::this_thread::sleep_until(deadline);
            }
            presentImage(slot.inputCopy, false);
            auto end = std::chrono::steady_clock::now();
            double latMs = slot.pushNs > 0
                ? std::chrono::duration<double, std::milli>(
                    end - std::chrono::steady_clock::time_point(
                        std::chrono::nanoseconds(slot.pushNs))).count()
                : 0.0;
            if (latMs < 0.0) latMs = 0.0;
            recordFrameStats(slot.queueMs, latMs);
            updateRuntimeDiag();
        }
        releaseSlot(idx);
    }
}

void workerLoop() {
    pthread_setname_np(pthread_self(), "fxfg-worker");
    for (;;) {
        Frame f;
        {
            std::unique_lock<std::mutex> lk(g.mu);
            g.cv.wait(lk, [&] { return g.stop || g.hasPending; });
            if (g.stop) break;
            if (!g.hasPending) continue;
            f = g.pending;
            g.pending = {};
            g.hasPending = false;
        }
        processFrame(f);
    }
    Frame last{};
    {
        std::lock_guard<std::mutex> lk(g.mu);
        if (g.hasPending) {
            last = g.pending;
            g.pending = {};
            g.hasPending = false;
        }
    }
    if (last.ahb) releaseFrame(last);
}

int initContext(int width, int height, int multiplier, bool halfFlow, bool performance,
                bool wideMotion, bool gpuTiming) {
    std::lock_guard<std::mutex> llk(g.lifecycleMu);
    if (g.initialized.load()) return kAlreadyInit;
    if (width < 32 || height < 32) return kFramegenFailed;
    g.width = (uint32_t)width;
    g.height = (uint32_t)height;
    g.multiplier = (uint32_t)std::clamp(multiplier, 2, (int)FX_MAX_FLOW_MULTIPLIER);
    g.performance = performance;
    g.halfFlow = halfFlow;
    g.wideMotion = wideMotion;
    g.gpuTiming = gpuTiming;
    g.frameId = 0;
    g.fxTimestamp = 0;
    g.haveSourceTs = false;
    g.lastSourceTs = 0;
    g.wasBypassed = false;
    g.generatedCount = 0;
    g.postedCount = 0;
    g.uniqueCount = 0;
    g.skippedDupCount = 0;
    g.captureCount = 0;
    g.havePrevLuma = false;
    g.dupStreak = 0;
    g.deviceLost.store(false);
    {
        std::lock_guard<std::mutex> lk(g.statMu);
        g.latencyMs = 0;
        g.queueMs = 0;
        g.flowMs = 0;
        g.fusionMs = 0;
        g.statWindowStartNs = 0;
        g.windowQueueSumMs = 0.0;
        g.windowLatencySumMs = 0.0;
        g.windowFrames = 0;
    }
    g.setDiag("FXFG-host initializing");
    if (!createInstanceAndDevice()) {
        destroyVulkanObjects();
        return kSessionFailed;
    }
    if (!createFrayxel()) {
        destroyVulkanObjects();
        return kFramegenFailed;
    }
    if (!createImages()) {
        if (g.stream && g.api.destroy) g.api.destroy(g.stream);
        g.stream = nullptr;
        destroyVulkanObjects();
        return kBufferAllocFailed;
    }
    {
        std::lock_guard<std::mutex> lk(g.mu);
        g.stop = false;
    }
    {
        std::lock_guard<std::mutex> lk(g.presentMu);
        g.presentStop = false;
        g.presentQueue.clear();
        for (auto &slot : g.slots) slot.inUse = false;
    }
    g.initialized.store(true);
    g.worker = std::thread(workerLoop);
    g.presenter = std::thread(presenterLoop);
    g.setDiag("FXFG-host ready");
    LOGI("init ok %dx%d mult=%u perf=%d half=%d wide=%d timing=%d (split command pools)",
         width, height, g.multiplier, (int)performance, (int)halfFlow, (int)wideMotion, (int)gpuTiming);
    return kOk;
}

void destroyContext() {
    std::lock_guard<std::mutex> llk(g.lifecycleMu);
    if (!g.initialized.load()) {
        std::lock_guard<std::mutex> lk(g.mu);
        if (g.hasPending) {
            releaseFrame(g.pending);
            g.pending = {};
            g.hasPending = false;
        }
        if (g.pendingWin) {
            ANativeWindow_release(g.pendingWin);
            g.pendingWin = nullptr;
            g.pendingW = g.pendingH = 0;
        }
        g.hasLastSet = false;
        g.lastSetWin = nullptr;
        g.lastSetW = g.lastSetH = 0;
        std::lock_guard<std::mutex> plk(g.presentMu);
        g.presentQueue.clear();
        for (auto &slot : g.slots) slot.inUse = false;
        return;
    }
    {
        std::lock_guard<std::mutex> lk(g.mu);
        g.stop = true;
    }
    g.cv.notify_all();
    {
        std::lock_guard<std::mutex> lk(g.presentMu);
        g.presentStop = true;
    }
    g.presentCv.notify_all();
    if (g.worker.joinable()) g.worker.join();
    if (g.presenter.joinable()) g.presenter.join();
    g.initialized.store(false);
    {
        std::lock_guard<std::mutex> lk(g.presentMu);
        g.presentQueue.clear();
        for (auto &slot : g.slots) slot.inUse = false;
    }
    {
        std::lock_guard<std::mutex> lk(g.mu);
        if (g.hasPending) {
            releaseFrame(g.pending);
            g.pending = {};
            g.hasPending = false;
        }
        if (g.pendingWin) {
            ANativeWindow_release(g.pendingWin);
            g.pendingWin = nullptr;
            g.pendingW = g.pendingH = 0;
        }
    }
    if (g.stream && g.api.destroy) {
        g.api.destroy(g.stream);
        g.stream = nullptr;
    }
    destroyVulkanObjects();
    {
        std::lock_guard<std::mutex> lk(g.mu);
        if (g.curWin) {
            ANativeWindow_release(g.curWin);
            g.curWin = nullptr;
        }
        g.curW = g.curH = 0;
        g.hasLastSet = false;
        g.lastSetWin = nullptr;
        g.lastSetW = g.lastSetH = 0;
    }
    g.setDiag("FXFG-host idle");
    LOGI("destroyed");
}

} // namespace

extern "C" JNIEXPORT jstring JNICALL
Java_xyz_linplayer_app_ui_player_FxfgNativeHost_nativeVersion(JNIEnv *env, jobject) {
    return env->NewStringUTF("lp-fxfg-host 1.1 (split-pool, Frayxel 0.9.1)");
}

extern "C" JNIEXPORT jint JNICALL
Java_xyz_linplayer_app_ui_player_FxfgNativeHost_initContext(
        JNIEnv *, jobject, jint width, jint height, jint multiplier,
        jboolean halfFlow, jboolean performance, jboolean wideMotion, jboolean gpuTiming) {
    return initContext(width, height, multiplier, halfFlow == JNI_TRUE,
                       performance == JNI_TRUE, wideMotion == JNI_TRUE,
                       gpuTiming == JNI_TRUE);
}

extern "C" JNIEXPORT jstring JNICALL
Java_xyz_linplayer_app_ui_player_FxfgNativeHost_getSwapchainDiag(JNIEnv *env, jobject) {
    std::string d = g.getDiag();
    return env->NewStringUTF(d.c_str());
}

extern "C" JNIEXPORT void JNICALL
Java_xyz_linplayer_app_ui_player_FxfgNativeHost_setOutputSurface(
        JNIEnv *env, jobject, jobject surface, jint w, jint h) {
    ANativeWindow *win = surface != nullptr ? ANativeWindow_fromSurface(env, surface) : nullptr;
    uint32_t uw = w > 0 ? (uint32_t)w : 0;
    uint32_t uh = h > 0 ? (uint32_t)h : 0;
    bool notify = false;
    {
        std::lock_guard<std::mutex> lk(g.mu);
        // 相同窗口与尺寸直接跳过，避免无意义的 vkDeviceWaitIdle 与 Swapchain 重建
        bool activeMatches = (g.pendingGen != g.curGen)
            ? (g.pendingWin == win && g.pendingW == uw && g.pendingH == uh)
            : (g.curWin == win && g.curW == uw && g.curH == uh);
        if (g.hasLastSet && g.lastSetWin == win && g.lastSetW == uw && g.lastSetH == uh && activeMatches) {
            if (win) ANativeWindow_release(win);
            return;
        }
        if (g.pendingWin) {
            ANativeWindow_release(g.pendingWin);
            g.pendingWin = nullptr;
        }
        if (win) ANativeWindow_acquire(win);
        g.pendingWin = win;
        g.pendingW = uw;
        g.pendingH = uh;
        g.pendingGen++;
        g.lastSetWin = win;
        g.lastSetW = uw;
        g.lastSetH = uh;
        g.hasLastSet = true;
        notify = true;
    }
    if (win) ANativeWindow_release(win);
    if (notify) {
        g.surfaceDirty.store(true, std::memory_order_release);
        g.cv.notify_all();
        g.presentCv.notify_all();
    }
}

extern "C" JNIEXPORT void JNICALL
Java_xyz_linplayer_app_ui_player_FxfgNativeHost_pushFrame(
        JNIEnv *env, jobject, jobject hardwareBuffer, jlong timestampNs) {
    if (hardwareBuffer == nullptr || !g.initialized.load(std::memory_order_relaxed)) return;
    AHardwareBuffer *ahb = AHardwareBuffer_fromHardwareBuffer(env, hardwareBuffer);
    if (!ahb) return;
    AHardwareBuffer_acquire(ahb);
    g.captureCount.fetch_add(1);
    {
        std::lock_guard<std::mutex> lk(g.mu);
        if (g.hasPending && g.pending.ahb) {
            AHardwareBuffer_release(g.pending.ahb);
        }
        g.pending.ahb = ahb;
        g.pending.timestampNs = (int64_t)timestampNs;
        g.pending.pushNs = (int64_t)std::chrono::duration_cast<std::chrono::nanoseconds>(
            std::chrono::steady_clock::now().time_since_epoch()).count();
        g.hasPending = true;
    }
    g.cv.notify_all();
}

extern "C" JNIEXPORT jlong JNICALL
Java_xyz_linplayer_app_ui_player_FxfgNativeHost_getGeneratedFrameCount(JNIEnv *, jobject) {
    return (jlong)g.generatedCount.load();
}

extern "C" JNIEXPORT jlong JNICALL
Java_xyz_linplayer_app_ui_player_FxfgNativeHost_getPostedFrameCount(JNIEnv *, jobject) {
    return (jlong)g.postedCount.load();
}

extern "C" JNIEXPORT jlong JNICALL
Java_xyz_linplayer_app_ui_player_FxfgNativeHost_getUniqueCaptureCount(JNIEnv *, jobject) {
    return (jlong)g.uniqueCount.load();
}

extern "C" JNIEXPORT jdouble JNICALL
Java_xyz_linplayer_app_ui_player_FxfgNativeHost_getGpuFlowMs(JNIEnv *, jobject) {
    std::lock_guard<std::mutex> lk(g.statMu);
    return (jdouble)g.flowMs;
}

extern "C" JNIEXPORT jdouble JNICALL
Java_xyz_linplayer_app_ui_player_FxfgNativeHost_getGpuFusionMs(JNIEnv *, jobject) {
    std::lock_guard<std::mutex> lk(g.statMu);
    return (jdouble)g.fusionMs;
}

extern "C" JNIEXPORT void JNICALL
Java_xyz_linplayer_app_ui_player_FxfgNativeHost_setBypass(JNIEnv *, jobject, jboolean bypass) {
    g.bypass.store(bypass == JNI_TRUE, std::memory_order_relaxed);
}

extern "C" JNIEXPORT void JNICALL
Java_xyz_linplayer_app_ui_player_FxfgNativeHost_setVsyncPeriodNs(JNIEnv *, jobject, jlong periodNs) {
    g.vsyncPeriodNs.store((int64_t)periodNs, std::memory_order_relaxed);
}

extern "C" JNIEXPORT void JNICALL
Java_xyz_linplayer_app_ui_player_FxfgNativeHost_destroyContext(JNIEnv *, jobject) {
    destroyContext();
}
