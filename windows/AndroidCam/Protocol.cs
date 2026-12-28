using System.Buffers.Binary;
using System.Text;

namespace AndroidCam;

internal static class Protocol
{
    public const int TcpPort = 4747;
    public const int UdpDiscoveryPort = 4748;
    public static readonly byte[] Magic = { (byte)'C', (byte)'A', (byte)'M', (byte)'1' };

    public const byte TypeJson = 3;
    public const byte TypeJpeg = 4;
    public const byte TypeH264 = 5;

    public const int HeaderSize = 17;
    public const int H264SubheaderSize = 4;
    public const byte H264FlagKeyFrame = 1;
    public const byte H264FlagCodecConfig = 2;

    public static byte[] PackJson(string json)
    {
        var payload = Encoding.UTF8.GetBytes(json);
        var packet = new byte[HeaderSize + payload.Length];
        packet[0] = Magic[0];
        packet[1] = Magic[1];
        packet[2] = Magic[2];
        packet[3] = Magic[3];
        packet[4] = TypeJson;
        BinaryPrimitives.WriteUInt32LittleEndian(packet.AsSpan(5, 4), (uint)payload.Length);
        BinaryPrimitives.WriteUInt64LittleEndian(packet.AsSpan(9, 8), 0);
        Buffer.BlockCopy(payload, 0, packet, HeaderSize, payload.Length);
        return packet;
    }

    public static bool TryReadHeader(ReadOnlySpan<byte> header, out byte type, out int size, out ulong timestampUs)
    {
        type = 0;
        size = 0;
        timestampUs = 0;
        if (header.Length < HeaderSize) return false;
        if (header[0] != Magic[0] || header[1] != Magic[1] || header[2] != Magic[2] || header[3] != Magic[3])
            return false;
        type = header[4];
        var rawSize = BinaryPrimitives.ReadUInt32LittleEndian(header.Slice(5, 4));
        if (rawSize > 16_000_000) return false;
        size = (int)rawSize;
        timestampUs = BinaryPrimitives.ReadUInt64LittleEndian(header.Slice(9, 8));
        return true;
    }

    public static bool TryReadH264Subheader(
        ReadOnlySpan<byte> payload,
        out bool isKeyFrame,
        out bool isConfig,
        out int rotationDegrees,
        out ushort seq)
    {
        isKeyFrame = false;
        isConfig = false;
        rotationDegrees = 0;
        seq = 0;
        if (payload.Length < H264SubheaderSize) return false;
        byte flags = payload[0];
        isKeyFrame = (flags & H264FlagKeyFrame) != 0;
        isConfig = (flags & H264FlagCodecConfig) != 0;
        rotationDegrees = ((flags >> 2) & 0x3) * 90;
        seq = BinaryPrimitives.ReadUInt16LittleEndian(payload.Slice(2, 2));
        return true;
    }
}
