/* ABI referee for the hand-written NVENC FFI in crates/encode/src/ffi.rs.
 * Includes the vendored NVIDIA header and prints sizeof / offsetof / bitfield positions for every
 * struct and field the Rust side binds, one per line:  "size NAME N", "off NAME.field N", "bit NAME.field N".
 * The output is committed as abi_expected.txt; `cargo test -p rift-encode` (and NvEnc::new at startup)
 * compares it with core::mem::size_of / offset_of of the Rust structs.
 * Build + run on the desktop (see docs): x86_64-w64-mingw32-clang abi.c -o abi.exe && abi.exe > abi_expected.txt
 */
#include <windows.h>
#include <stddef.h>
#include <stdio.h>
#include <string.h>
#include "nvEncodeAPI.h"

#define SZ(T) printf("size %s %zu\n", #T, sizeof(T))
#define OFF(T, f) printf("off %s.%s %zu\n", #T, #f, offsetof(T, f))
/* position of a bitfield: set it to 1 in a zeroed struct and report the lowest set bit counted from byte 0 */
#define BIT(T, f) do { T x; memset(&x, 0, sizeof x); x.f = 1; unsigned char *p = (unsigned char *)&x; \
    for (size_t i = 0; i < sizeof x; i++) for (int b = 0; b < 8; b++) if (p[i] & (1 << b)) { \
        printf("bit %s.%s %zu\n", #T, #f, i * 8 + b); i = sizeof x; break; } } while (0)

int main(void) {
    printf("apiversion %u\n", (unsigned)NVENCAPI_VERSION);
    printf("ver NV_ENCODE_API_FUNCTION_LIST_VER %u\n", (unsigned)NV_ENCODE_API_FUNCTION_LIST_VER);
    printf("ver NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER %u\n", (unsigned)NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS_VER);
    printf("ver NV_ENC_CONFIG_VER %u\n", (unsigned)NV_ENC_CONFIG_VER);
    printf("ver NV_ENC_INITIALIZE_PARAMS_VER %u\n", (unsigned)NV_ENC_INITIALIZE_PARAMS_VER);
    printf("ver NV_ENC_PRESET_CONFIG_VER %u\n", (unsigned)NV_ENC_PRESET_CONFIG_VER);
    printf("ver NV_ENC_PIC_PARAMS_VER %u\n", (unsigned)NV_ENC_PIC_PARAMS_VER);
    printf("ver NV_ENC_LOCK_BITSTREAM_VER %u\n", (unsigned)NV_ENC_LOCK_BITSTREAM_VER);
    printf("ver NV_ENC_MAP_INPUT_RESOURCE_VER %u\n", (unsigned)NV_ENC_MAP_INPUT_RESOURCE_VER);
    printf("ver NV_ENC_REGISTER_RESOURCE_VER %u\n", (unsigned)NV_ENC_REGISTER_RESOURCE_VER);
    printf("ver NV_ENC_CREATE_BITSTREAM_BUFFER_VER %u\n", (unsigned)NV_ENC_CREATE_BITSTREAM_BUFFER_VER);
    printf("ver NV_ENC_SEQUENCE_PARAM_PAYLOAD_VER %u\n", (unsigned)NV_ENC_SEQUENCE_PARAM_PAYLOAD_VER);
    printf("ver NV_ENC_RC_PARAMS_VER %u\n", (unsigned)NV_ENC_RC_PARAMS_VER);
    printf("ver NV_ENC_RECONFIGURE_PARAMS_VER %u\n", (unsigned)NV_ENC_RECONFIGURE_PARAMS_VER);

    SZ(GUID);
    SZ(NV_ENCODE_API_FUNCTION_LIST);
    OFF(NV_ENCODE_API_FUNCTION_LIST, nvEncOpenEncodeSession);
    OFF(NV_ENCODE_API_FUNCTION_LIST, nvEncInitializeEncoder);
    OFF(NV_ENCODE_API_FUNCTION_LIST, nvEncCreateBitstreamBuffer);
    OFF(NV_ENCODE_API_FUNCTION_LIST, nvEncDestroyBitstreamBuffer);
    OFF(NV_ENCODE_API_FUNCTION_LIST, nvEncEncodePicture);
    OFF(NV_ENCODE_API_FUNCTION_LIST, nvEncLockBitstream);
    OFF(NV_ENCODE_API_FUNCTION_LIST, nvEncUnlockBitstream);
    OFF(NV_ENCODE_API_FUNCTION_LIST, nvEncGetSequenceParams);
    OFF(NV_ENCODE_API_FUNCTION_LIST, nvEncMapInputResource);
    OFF(NV_ENCODE_API_FUNCTION_LIST, nvEncUnmapInputResource);
    OFF(NV_ENCODE_API_FUNCTION_LIST, nvEncDestroyEncoder);
    OFF(NV_ENCODE_API_FUNCTION_LIST, nvEncOpenEncodeSessionEx);
    OFF(NV_ENCODE_API_FUNCTION_LIST, nvEncRegisterResource);
    OFF(NV_ENCODE_API_FUNCTION_LIST, nvEncUnregisterResource);
    OFF(NV_ENCODE_API_FUNCTION_LIST, nvEncReconfigureEncoder);
    OFF(NV_ENCODE_API_FUNCTION_LIST, nvEncGetLastErrorString);
    OFF(NV_ENCODE_API_FUNCTION_LIST, nvEncGetEncodePresetConfigEx);
    OFF(NV_ENCODE_API_FUNCTION_LIST, reserved2);

    SZ(NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS);
    OFF(NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS, deviceType);
    OFF(NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS, device);
    OFF(NV_ENC_OPEN_ENCODE_SESSION_EX_PARAMS, apiVersion);

    SZ(NV_ENC_QP);
    SZ(NV_ENC_RC_PARAMS);
    OFF(NV_ENC_RC_PARAMS, rateControlMode);
    OFF(NV_ENC_RC_PARAMS, constQP);
    OFF(NV_ENC_RC_PARAMS, averageBitRate);
    OFF(NV_ENC_RC_PARAMS, maxBitRate);
    OFF(NV_ENC_RC_PARAMS, vbvBufferSize);
    OFF(NV_ENC_RC_PARAMS, vbvInitialDelay);
    BIT(NV_ENC_RC_PARAMS, enableAQ);
    BIT(NV_ENC_RC_PARAMS, enableLookahead);
    BIT(NV_ENC_RC_PARAMS, enableTemporalAQ);
    OFF(NV_ENC_RC_PARAMS, minQP);
    OFF(NV_ENC_RC_PARAMS, targetQuality);
    OFF(NV_ENC_RC_PARAMS, targetQualityLSB);
    OFF(NV_ENC_RC_PARAMS, lookaheadDepth);
    OFF(NV_ENC_RC_PARAMS, multiPass);
    OFF(NV_ENC_RC_PARAMS, lookaheadLevel);

    SZ(NV_ENC_CONFIG_H264_VUI_PARAMETERS);
    OFF(NV_ENC_CONFIG_H264_VUI_PARAMETERS, videoSignalTypePresentFlag);
    OFF(NV_ENC_CONFIG_H264_VUI_PARAMETERS, videoFormat);
    OFF(NV_ENC_CONFIG_H264_VUI_PARAMETERS, videoFullRangeFlag);
    OFF(NV_ENC_CONFIG_H264_VUI_PARAMETERS, colourDescriptionPresentFlag);
    OFF(NV_ENC_CONFIG_H264_VUI_PARAMETERS, colourPrimaries);
    OFF(NV_ENC_CONFIG_H264_VUI_PARAMETERS, transferCharacteristics);
    OFF(NV_ENC_CONFIG_H264_VUI_PARAMETERS, colourMatrix);
    OFF(NV_ENC_CONFIG_H264_VUI_PARAMETERS, timingInfoPresentFlag);
    OFF(NV_ENC_CONFIG_H264_VUI_PARAMETERS, reserved);

    SZ(NV_ENC_CONFIG_H264);
    BIT(NV_ENC_CONFIG_H264, repeatSPSPPS);
    BIT(NV_ENC_CONFIG_H264, outputAUD);
    BIT(NV_ENC_CONFIG_H264, disableSPSPPS);
    OFF(NV_ENC_CONFIG_H264, level);
    OFF(NV_ENC_CONFIG_H264, idrPeriod);
    OFF(NV_ENC_CONFIG_H264, entropyCodingMode);
    OFF(NV_ENC_CONFIG_H264, maxNumRefFrames);
    OFF(NV_ENC_CONFIG_H264, sliceMode);
    OFF(NV_ENC_CONFIG_H264, h264VUIParameters);
    OFF(NV_ENC_CONFIG_H264, chromaFormatIDC);
    OFF(NV_ENC_CONFIG_H264, useBFramesAsRef);
    OFF(NV_ENC_CONFIG_H264, tfLevel);
    OFF(NV_ENC_CONFIG_H264, reserved1);

    SZ(NV_ENC_CODEC_CONFIG);
    SZ(NV_ENC_CONFIG);
    OFF(NV_ENC_CONFIG, profileGUID);
    OFF(NV_ENC_CONFIG, gopLength);
    OFF(NV_ENC_CONFIG, frameIntervalP);
    OFF(NV_ENC_CONFIG, monoChromeEncoding);
    OFF(NV_ENC_CONFIG, frameFieldMode);
    OFF(NV_ENC_CONFIG, mvPrecision);
    OFF(NV_ENC_CONFIG, rcParams);
    OFF(NV_ENC_CONFIG, encodeCodecConfig);
    OFF(NV_ENC_CONFIG, reserved);

    SZ(NVENC_EXTERNAL_ME_HINT_COUNTS_PER_BLOCKTYPE);
    SZ(NV_ENC_INITIALIZE_PARAMS);
    OFF(NV_ENC_INITIALIZE_PARAMS, encodeGUID);
    OFF(NV_ENC_INITIALIZE_PARAMS, presetGUID);
    OFF(NV_ENC_INITIALIZE_PARAMS, encodeWidth);
    OFF(NV_ENC_INITIALIZE_PARAMS, encodeHeight);
    OFF(NV_ENC_INITIALIZE_PARAMS, darWidth);
    OFF(NV_ENC_INITIALIZE_PARAMS, frameRateNum);
    OFF(NV_ENC_INITIALIZE_PARAMS, frameRateDen);
    OFF(NV_ENC_INITIALIZE_PARAMS, enableEncodeAsync);
    OFF(NV_ENC_INITIALIZE_PARAMS, enablePTD);
    OFF(NV_ENC_INITIALIZE_PARAMS, privDataSize);
    OFF(NV_ENC_INITIALIZE_PARAMS, privData);
    OFF(NV_ENC_INITIALIZE_PARAMS, encodeConfig);
    OFF(NV_ENC_INITIALIZE_PARAMS, maxEncodeWidth);
    OFF(NV_ENC_INITIALIZE_PARAMS, maxEncodeHeight);
    OFF(NV_ENC_INITIALIZE_PARAMS, maxMEHintCountsPerBlock);
    OFF(NV_ENC_INITIALIZE_PARAMS, tuningInfo);
    OFF(NV_ENC_INITIALIZE_PARAMS, bufferFormat);
    OFF(NV_ENC_INITIALIZE_PARAMS, numStateBuffers);
    OFF(NV_ENC_INITIALIZE_PARAMS, outputStatsLevel);
    OFF(NV_ENC_INITIALIZE_PARAMS, reserved1);

    SZ(NV_ENC_PRESET_CONFIG);
    OFF(NV_ENC_PRESET_CONFIG, presetCfg);

    SZ(NV_ENC_CODEC_PIC_PARAMS);
    SZ(NV_ENC_PIC_PARAMS);
    OFF(NV_ENC_PIC_PARAMS, inputWidth);
    OFF(NV_ENC_PIC_PARAMS, inputPitch);
    OFF(NV_ENC_PIC_PARAMS, encodePicFlags);
    OFF(NV_ENC_PIC_PARAMS, frameIdx);
    OFF(NV_ENC_PIC_PARAMS, inputTimeStamp);
    OFF(NV_ENC_PIC_PARAMS, inputDuration);
    OFF(NV_ENC_PIC_PARAMS, inputBuffer);
    OFF(NV_ENC_PIC_PARAMS, outputBitstream);
    OFF(NV_ENC_PIC_PARAMS, completionEvent);
    OFF(NV_ENC_PIC_PARAMS, bufferFmt);
    OFF(NV_ENC_PIC_PARAMS, pictureStruct);
    OFF(NV_ENC_PIC_PARAMS, pictureType);
    OFF(NV_ENC_PIC_PARAMS, codecPicParams);
    OFF(NV_ENC_PIC_PARAMS, meHintCountsPerBlock);
    OFF(NV_ENC_PIC_PARAMS, reserved2);
    OFF(NV_ENC_PIC_PARAMS, qpDeltaMap);
    OFF(NV_ENC_PIC_PARAMS, alphaBuffer);
    OFF(NV_ENC_PIC_PARAMS, outputReconBuffer);
    OFF(NV_ENC_PIC_PARAMS, reserved3);
    OFF(NV_ENC_PIC_PARAMS, reserved6);

    SZ(NV_ENC_LOCK_BITSTREAM);
    BIT(NV_ENC_LOCK_BITSTREAM, doNotWait);
    OFF(NV_ENC_LOCK_BITSTREAM, outputBitstream);
    OFF(NV_ENC_LOCK_BITSTREAM, sliceOffsets);
    OFF(NV_ENC_LOCK_BITSTREAM, frameIdx);
    OFF(NV_ENC_LOCK_BITSTREAM, hwEncodeStatus);
    OFF(NV_ENC_LOCK_BITSTREAM, numSlices);
    OFF(NV_ENC_LOCK_BITSTREAM, bitstreamSizeInBytes);
    OFF(NV_ENC_LOCK_BITSTREAM, outputTimeStamp);
    OFF(NV_ENC_LOCK_BITSTREAM, outputDuration);
    OFF(NV_ENC_LOCK_BITSTREAM, bitstreamBufferPtr);
    OFF(NV_ENC_LOCK_BITSTREAM, pictureType);
    OFF(NV_ENC_LOCK_BITSTREAM, pictureStruct);
    OFF(NV_ENC_LOCK_BITSTREAM, frameAvgQP);
    OFF(NV_ENC_LOCK_BITSTREAM, outputStatsPtr);
    OFF(NV_ENC_LOCK_BITSTREAM, frameIdxDisplay);
    OFF(NV_ENC_LOCK_BITSTREAM, reserved1);
    OFF(NV_ENC_LOCK_BITSTREAM, reserved2);
    OFF(NV_ENC_LOCK_BITSTREAM, reservedInternal);

    SZ(NV_ENC_MAP_INPUT_RESOURCE);
    OFF(NV_ENC_MAP_INPUT_RESOURCE, subResourceIndex);
    OFF(NV_ENC_MAP_INPUT_RESOURCE, inputResource);
    OFF(NV_ENC_MAP_INPUT_RESOURCE, registeredResource);
    OFF(NV_ENC_MAP_INPUT_RESOURCE, mappedResource);
    OFF(NV_ENC_MAP_INPUT_RESOURCE, mappedBufferFmt);

    SZ(NV_ENC_REGISTER_RESOURCE);
    OFF(NV_ENC_REGISTER_RESOURCE, resourceType);
    OFF(NV_ENC_REGISTER_RESOURCE, width);
    OFF(NV_ENC_REGISTER_RESOURCE, height);
    OFF(NV_ENC_REGISTER_RESOURCE, pitch);
    OFF(NV_ENC_REGISTER_RESOURCE, subResourceIndex);
    OFF(NV_ENC_REGISTER_RESOURCE, resourceToRegister);
    OFF(NV_ENC_REGISTER_RESOURCE, registeredResource);
    OFF(NV_ENC_REGISTER_RESOURCE, bufferFormat);
    OFF(NV_ENC_REGISTER_RESOURCE, bufferUsage);
    OFF(NV_ENC_REGISTER_RESOURCE, pInputFencePoint);
    OFF(NV_ENC_REGISTER_RESOURCE, chromaOffset);
    OFF(NV_ENC_REGISTER_RESOURCE, reserved1);
    OFF(NV_ENC_REGISTER_RESOURCE, reserved2);

    SZ(NV_ENC_CREATE_BITSTREAM_BUFFER);
    OFF(NV_ENC_CREATE_BITSTREAM_BUFFER, size);
    OFF(NV_ENC_CREATE_BITSTREAM_BUFFER, memoryHeap);
    OFF(NV_ENC_CREATE_BITSTREAM_BUFFER, bitstreamBuffer);
    OFF(NV_ENC_CREATE_BITSTREAM_BUFFER, bitstreamBufferPtr);

    SZ(NV_ENC_SEQUENCE_PARAM_PAYLOAD);
    OFF(NV_ENC_SEQUENCE_PARAM_PAYLOAD, inBufferSize);
    OFF(NV_ENC_SEQUENCE_PARAM_PAYLOAD, spsId);
    OFF(NV_ENC_SEQUENCE_PARAM_PAYLOAD, spsppsBuffer);
    OFF(NV_ENC_SEQUENCE_PARAM_PAYLOAD, outSPSPPSPayloadSize);

    SZ(NV_ENC_RECONFIGURE_PARAMS);
    OFF(NV_ENC_RECONFIGURE_PARAMS, reInitEncodeParams);
    BIT(NV_ENC_RECONFIGURE_PARAMS, resetEncoder);
    BIT(NV_ENC_RECONFIGURE_PARAMS, forceIDR);
    OFF(NV_ENC_RECONFIGURE_PARAMS, reserved2);
    return 0;
}
