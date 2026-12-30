#pragma once

#include <stdint.h>
#include <vulkan/vulkan.h>

#ifdef __cplusplus
extern "C" {
#endif

// 与官方 Frayxel Vulkan Android SDK (`libfrayxel_vk.so` v0.9.1) 导出的
// fxGetRealtimeApiVulkan(FXRT_ABI_V2, ...) 逐字节对齐的 C ABI。
// 已对照 shiquc/Frayxel-Frame-Generation 的 native/frayxel_rt.h、frayxel_rt_vk.h 核验。

#define FXRT_ABI_V2 0x00020000u

typedef uint32_t (*FxGetVersionFn)(void);

enum {
    FX_MAX_FLOW_MULTIPLIER = 6,
    FX_MAX_OUTPUTS = FX_MAX_FLOW_MULTIPLIER - 1,
    FX_FORMAT_INPUT = 1,
    FX_FORMAT_OUTPUT = 2,
};

enum {
    FXRT_OK = 0,
    FXRT_WARMUP = 1,
    FXRT_HISTORY_ONLY = 2,
    FXRT_NOT_READY = 3,
    FXRT_INVALID = -1,
    FXRT_UNSUPPORTED = -2,
    FXRT_DEVICE_LOST = -3,
    FXRT_FAILED = -4,
    FXRT_ABI_MISMATCH = -5,
};

enum {
    FXRT_FLOW = 0,
    FXRT_STANDARD = 0,
    FXRT_PERFORMANCE = 1,
    FXRT_BALANCED = 2,
    FXRT_RESET_BEFORE = 1u,
    FXRT_CAP_FLOW = 1u,
    FXRT_CAP_BALANCED = 128u,
    FXRT_HALF_FLOW = 1u,
    FXRT_WIDE_MOTION = 2u,
    FXRT_TIMING = 8u,
};

typedef struct FxRtStreamVk FxRtStreamVk;

typedef struct FxRtConfig {
    uint32_t structSize;
    uint32_t algorithm;
    uint32_t shaderVariant;
    uint32_t weightCount;
    const float *weights;
    uint32_t options;
    uint32_t lumaMode;
} FxRtConfig;

typedef struct FxRtCaps {
    uint32_t structSize;
    uint32_t flags;
    uint32_t maxFlowMultiplier;
    uint32_t maxModelMultiplier;
} FxRtCaps;

typedef struct FxRtResult {
    uint32_t structSize;
    uint32_t validMask;
    uint64_t previousId;
    uint64_t currentId;
} FxRtResult;

typedef struct FxRtTiming {
    uint32_t structSize;
    uint32_t validMask;
    uint64_t previousId;
    uint64_t currentId;
    double flowMs;
    double fusionMs;
} FxRtTiming;

typedef struct FxRtInputVk {
    uint32_t structSize;
    uint32_t flags;
    uint32_t multiplier;
    uint32_t outputMask;
    uint64_t frameId;
    uint64_t timestampNs;
    uint32_t slot;
    uint32_t width;
    uint32_t height;
    VkFormat format;
    VkCommandBuffer commands;
    VkImage current;
    VkImage outputs[FX_MAX_OUTPUTS];
} FxRtInputVk;

typedef struct FxRtApiVk {
    uint32_t structSize;
    uint32_t abiVersion;
    int32_t (*getCaps)(VkPhysicalDevice, VkDevice, uint32_t queueFamily, FxRtCaps *);
    int32_t (*create)(VkPhysicalDevice, VkDevice, uint32_t queueFamily, const FxRtConfig *,
                      uint64_t imageBudgetBytes, FxRtStreamVk **);
    int32_t (*queryFormat)(FxRtStreamVk *, uint32_t format, uint32_t *flags);
    int32_t (*record)(FxRtStreamVk *, const FxRtInputVk *, FxRtResult *);
    int32_t (*submitted)(FxRtStreamVk *, uint32_t slot, VkFence);
    int32_t (*cancel)(FxRtStreamVk *, uint32_t slot);
    int32_t (*retire)(FxRtStreamVk *, uint32_t slot);
    int32_t (*reset)(FxRtStreamVk *);
    void (*destroy)(FxRtStreamVk *);
    const char *(*lastError)(void);
    int32_t (*pollTiming)(FxRtStreamVk *, FxRtTiming *);
    uint64_t (*imageBytes)(FxRtStreamVk *);
} FxRtApiVk;

typedef int32_t (*FxRtGetApiVkFn)(uint32_t requestedAbi, FxRtApiVk *api);

#ifdef __cplusplus
}
#include <stddef.h>
static_assert(sizeof(FxRtApiVk) == 104, "FxRtApiVk ABI size must be 104 bytes");
static_assert(sizeof(FxRtInputVk) == 104, "FxRtInputVk ABI size must be 104 bytes");
static_assert(offsetof(FxRtApiVk, getCaps) == 8, "FxRtApiVk.getCaps offset mismatch");
static_assert(offsetof(FxRtApiVk, destroy) == 72, "FxRtApiVk.destroy offset mismatch");
static_assert(offsetof(FxRtApiVk, imageBytes) == 96, "FxRtApiVk.imageBytes offset mismatch");
#endif
