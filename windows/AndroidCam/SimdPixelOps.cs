using System.Runtime.CompilerServices;
using System.Runtime.Intrinsics;
using System.Runtime.Intrinsics.X86;

namespace AndroidCam;

/// <summary>
/// Hand-tuned AVX2 / SSSE3 SIMD pixel operations for zero-allocation direct writes into
/// UnityCapture shared memory (CPU software decode / legacy JPEG fallback).
/// </summary>
internal static unsafe class SimdPixelOps
{
    private static readonly Vector256<byte> SwapRbMask256 = Vector256.Create(
        (byte)2, 1, 0, 3, 6, 5, 4, 7, 10, 9, 8, 11, 14, 13, 12, 15,
        2, 1, 0, 3, 6, 5, 4, 7, 10, 9, 8, 11, 14, 13, 12, 15);

    private static readonly Vector128<byte> SwapRbMask128 = Vector128.Create(
        (byte)2, 1, 0, 3, 6, 5, 4, 7, 10, 9, 8, 11, 14, 13, 12, 15);

    /// <summary>
    /// Copies top-down RGBA rows into bottom-up RGBA destination (for UnityCapture FORMAT_UINT8).
    /// </summary>
    public static void CopyRgbaFlipped(byte* src, int srcStride, int width, int height, byte* dst)
    {
        int rowBytes = width * 4;
        for (int y = 0; y < height; y++)
        {
            Buffer.MemoryCopy(
                src + (long)(height - 1 - y) * srcStride,
                dst + (long)y * rowBytes,
                rowBytes,
                rowBytes);
        }
    }

    /// <summary>
    /// Converts top-down BGRA to bottom-up RGBA in a single AVX2/SSSE3 pass.
    /// </summary>
    public static void BgraToRgbaFlipped(byte* src, int srcStride, int width, int height, byte* dst)
    {
        int rowBytes = width * 4;
        for (int y = 0; y < height; y++)
        {
            byte* sRow = src + (long)(height - 1 - y) * srcStride;
            byte* dRow = dst + (long)y * rowBytes;
            int x = 0;
            if (Avx2.IsSupported)
            {
                int limit = rowBytes - 32;
                for (; x <= limit; x += 32)
                {
                    var v = Avx.LoadVector256(sRow + x);
                    Avx.Store(dRow + x, Avx2.Shuffle(v, SwapRbMask256));
                }
            }
            if (Ssse3.IsSupported)
            {
                int limit = rowBytes - 16;
                for (; x <= limit; x += 16)
                {
                    var v = Sse2.LoadVector128(sRow + x);
                    Sse2.Store(dRow + x, Ssse3.Shuffle(v, SwapRbMask128));
                }
            }
            for (; x < rowBytes; x += 4)
            {
                dRow[x + 0] = sRow[x + 2];
                dRow[x + 1] = sRow[x + 1];
                dRow[x + 2] = sRow[x + 0];
                dRow[x + 3] = 255;
            }
        }
    }

    /// <summary>
    /// High-speed NV12 (BT.709 limited range) -> bottom-up RGBA conversion, with optional rotation and
    /// nearest/bilinear scaling directly into [dstRgba] (width = dstW, height = dstH, tight stride = dstW * 4).
    /// Uses AVX2 fast path for the common unscaled 0° case (~0.4 ms at 1080p).
    /// </summary>
    public static void Nv12ToRgbaFlipped(
        byte* yPlane, int yStride,
        byte* uvPlane, int uvStride,
        int srcW, int srcH,
        int rotationDegrees,
        byte* dstRgba, int dstW, int dstH)
    {
        if (rotationDegrees == 0 && srcW == dstW && srcH == dstH)
        {
            Nv12ToRgbaFlippedFast0(yPlane, yStride, uvPlane, uvStride, srcW, srcH, dstRgba);
            return;
        }

        // General rotated / scaled direct path (writes bottom-up RGBA directly to shared memory)
        int rot = ((rotationDegrees % 360) + 360) % 360;
        int rotW = (rot == 90 || rot == 270) ? srcH : srcW;
        int rotH = (rot == 90 || rot == 270) ? srcW : srcH;

        for (int dy = 0; dy < dstH; dy++)
        {
            // Bottom-up destination row corresponds to top-down logical row (dstH - 1 - dy)
            int ly = ((dstH - 1 - dy) * rotH) / dstH;
            byte* dRow = dstRgba + (long)dy * dstW * 4;
            for (int dx = 0; dx < dstW; dx++)
            {
                int lx = (dx * rotW) / dstW;
                int sx, sy;
                switch (rot)
                {
                    case 90:
                        sx = ly;
                        sy = srcH - 1 - lx;
                        break;
                    case 180:
                        sx = srcW - 1 - lx;
                        sy = srcH - 1 - ly;
                        break;
                    case 270:
                        sx = srcW - 1 - ly;
                        sy = lx;
                        break;
                    default:
                        sx = lx;
                        sy = ly;
                        break;
                }
                int yVal = yPlane[(long)sy * yStride + sx];
                int uvOff = (sy >> 1) * uvStride + (sx & ~1);
                int uVal = uvPlane[uvOff] - 128;
                int vVal = uvPlane[uvOff + 1] - 128;

                int c = (yVal - 16) * 298;
                int r = (c + 459 * vVal + 128) >> 8;
                int g = (c - 55 * uVal - 136 * vVal + 128) >> 8;
                int b = (c + 541 * uVal + 128) >> 8;

                int o = dx * 4;
                dRow[o + 0] = ClampByte(r);
                dRow[o + 1] = ClampByte(g);
                dRow[o + 2] = ClampByte(b);
                dRow[o + 3] = 255;
            }
        }
    }

    private static void Nv12ToRgbaFlippedFast0(
        byte* yPlane, int yStride,
        byte* uvPlane, int uvStride,
        int w, int h,
        byte* dst)
    {
        int rowBytes = w * 4;
        if (Avx2.IsSupported && w >= 16)
        {
            var v16 = Vector256.Create((short)16);
            var v128 = Vector256.Create((short)128);
            var vRound = Vector256.Create((short)32);
            // BT.709 Q6 fixed-point coefficients (>> 6): fits cleanly in signed int16!
            // Y' = 1.164 * (Y-16) => 74/64
            // R  = Y' + 1.793 * V => +115/64
            // G  = Y' - 0.213 * U - 0.533 * V => -14/64, -34/64
            // B  = Y' + 2.112 * U => +135/64
            var kY = Vector256.Create((short)74);
            var kRv = Vector256.Create((short)115);
            var kGu = Vector256.Create((short)-14);
            var kGv = Vector256.Create((short)-34);
            var kBu = Vector256.Create((short)135);
            var alpha = Vector256.Create((byte)255);
            var uvMask = Vector128.Create(
                (byte)0, 0, 2, 2, 4, 4, 6, 6, 8, 8, 10, 10, 12, 12, 14, 14);
            var vvMask = Vector128.Create(
                (byte)1, 1, 3, 3, 5, 5, 7, 7, 9, 9, 11, 11, 13, 13, 15, 15);

            for (int y = 0; y < h; y++)
            {
                byte* yRow = yPlane + (long)y * yStride;
                byte* uvRow = uvPlane + (long)(y >> 1) * uvStride;
                byte* dRow = dst + (long)(h - 1 - y) * rowBytes;

                int x = 0;
                int limit = w - 16;
                for (; x <= limit; x += 16)
                {
                    // Load 16 Y bytes and widen to 16 int16
                    var yBytes = Sse2.LoadVector128(yRow + x);
                    var y16 = Avx2.Subtract(Avx2.ConvertToVector256Int16(yBytes), v16);
                    var c16 = Avx2.Add(Avx2.MultiplyLow(y16, kY), vRound);

                    // Load 16 interleaved UV bytes (8 pairs for 16 pixels) and duplicate each U, V to 16 bytes
                    var uvRaw = Sse2.LoadVector128(uvRow + x);
                    var uBytes = Ssse3.Shuffle(uvRaw, uvMask);
                    var vBytes = Ssse3.Shuffle(uvRaw, vvMask);

                    var u16 = Avx2.Subtract(Avx2.ConvertToVector256Int16(uBytes), v128);
                    var v16s = Avx2.Subtract(Avx2.ConvertToVector256Int16(vBytes), v128);

                    var r16 = Avx2.ShiftRightArithmetic(Avx2.AddSaturate(c16, Avx2.MultiplyLow(v16s, kRv)), 6);
                    var g16 = Avx2.ShiftRightArithmetic(
                        Avx2.AddSaturate(c16, Avx2.AddSaturate(Avx2.MultiplyLow(u16, kGu), Avx2.MultiplyLow(v16s, kGv))), 6);
                    var b16 = Avx2.ShiftRightArithmetic(Avx2.AddSaturate(c16, Avx2.MultiplyLow(u16, kBu)), 6);

                    // Pack int16 -> saturated uint8 (lane-interleaved)
                    // PackUnsignedSaturate(r, g) puts [r0..7, g0..7 | r8..15, g8..15]
                    // Instead, pack r with zero, unpack cleanly to RGBA!
                    var r8 = Avx2.Permute4x64(Avx2.PackUnsignedSaturate(r16, r16).AsUInt64(), 0b11_01_10_00).AsByte();
                    var g8 = Avx2.Permute4x64(Avx2.PackUnsignedSaturate(g16, g16).AsUInt64(), 0b11_01_10_00).AsByte();
                    var b8 = Avx2.Permute4x64(Avx2.PackUnsignedSaturate(b16, b16).AsUInt64(), 0b11_01_10_00).AsByte();

                    // First 16 bytes of r8, g8, b8 hold pixels 0..15 in order!
                    var r128 = r8.GetLower();
                    var g128 = g8.GetLower();
                    var b128 = b8.GetLower();
                    var a128 = alpha.GetLower();

                    var rgLo = Sse2.UnpackLow(r128, g128);
                    var rgHi = Sse2.UnpackHigh(r128, g128);
                    var baLo = Sse2.UnpackLow(b128, a128);
                    var baHi = Sse2.UnpackHigh(b128, a128);

                    Sse2.Store(dRow + x * 4 + 0, Sse2.UnpackLow(rgLo.AsUInt16(), baLo.AsUInt16()).AsByte());
                    Sse2.Store(dRow + x * 4 + 16, Sse2.UnpackHigh(rgLo.AsUInt16(), baLo.AsUInt16()).AsByte());
                    Sse2.Store(dRow + x * 4 + 32, Sse2.UnpackLow(rgHi.AsUInt16(), baHi.AsUInt16()).AsByte());
                    Sse2.Store(dRow + x * 4 + 48, Sse2.UnpackHigh(rgHi.AsUInt16(), baHi.AsUInt16()).AsByte());
                }

                for (; x < w; x++)
                {
                    int yVal = yRow[x];
                    int uvOff = x & ~1;
                    int uVal = uvRow[uvOff] - 128;
                    int vVal = uvRow[uvOff + 1] - 128;
                    int c = (yVal - 16) * 298;
                    int o = x * 4;
                    dRow[o + 0] = ClampByte((c + 459 * vVal + 128) >> 8);
                    dRow[o + 1] = ClampByte((c - 55 * uVal - 136 * vVal + 128) >> 8);
                    dRow[o + 2] = ClampByte((c + 541 * uVal + 128) >> 8);
                    dRow[o + 3] = 255;
                }
            }
            return;
        }

        // Scalar fallback for non-AVX2 CPUs
        for (int y = 0; y < h; y++)
        {
            byte* yRow = yPlane + (long)y * yStride;
            byte* uvRow = uvPlane + (long)(y >> 1) * uvStride;
            byte* dRow = dst + (long)(h - 1 - y) * rowBytes;
            for (int x = 0; x < w; x++)
            {
                int yVal = yRow[x];
                int uvOff = x & ~1;
                int uVal = uvRow[uvOff] - 128;
                int vVal = uvRow[uvOff + 1] - 128;
                int c = (yVal - 16) * 298;
                int o = x * 4;
                dRow[o + 0] = ClampByte((c + 459 * vVal + 128) >> 8);
                dRow[o + 1] = ClampByte((c - 55 * uVal - 136 * vVal + 128) >> 8);
                dRow[o + 2] = ClampByte((c + 541 * uVal + 128) >> 8);
                dRow[o + 3] = 255;
            }
        }
    }

    [MethodImpl(MethodImplOptions.AggressiveInlining)]
    private static byte ClampByte(int v) => (uint)v <= 255u ? (byte)v : (v < 0 ? (byte)0 : (byte)255);
}
