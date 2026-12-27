using Streaming.Sdk;
using System;
using System.IO;
using System.Text;

unsafe class Consumer
{
    static void Check(bool ok)
    {
        if (!ok) throw new InvalidOperationException("Unexpected HDR response");
    }

    static byte[] Peer(string method, ReadOnlySpan<byte> input)
    {
        switch (method)
        {
            case "hdr.authorize":
                Endpoint.WithNativeView("context", "cuda.context", (p, n) => Check(p != null && n == 0));
                break;
            case "hdr.produce":
                // Only run.sh's isolated fixture supplies CPU memory here.
                Endpoint.WithNativeView("image", "cuda.rgba8", (p, n) =>
                {
                    Check(n == 1144);
                    *(byte*)p = 0x34;
                });
                break;
            case "hdr.output":
                Endpoint.WithNativeView("image", "cuda.rgb10a2", (p, n) =>
                {
                    Check(n == 1144);
                    Console.OpenStandardOutput().WriteByte(*(byte*)p);
                });
                break;
            default:
                throw new InvalidOperationException("Unexpected callback");
        }
        return "true"u8.ToArray();
    }

    static void Main()
    {
        using var ep = new Endpoint("hdr", peer: Peer);
        var device = GC.AllocateArray<byte>(1, pinned: true);
        var frame = GC.AllocateArray<byte>(1, pinned: true);
        fixed (byte* d = device, f = frame)
        {
            ep.BindNative("gpu", "cuda.context", d, 0, device);
            ep.BindNative("work", "cuda.frame", f, 0, frame);
        }
        var opened = ep.Call("open_in_current_context", File.ReadAllBytes("private.json"));
        Check(Encoding.UTF8.GetString(opened).Contains("\"packed\":false"));
        ep.Unbind("gpu");
        GC.Collect();
        var result = ep.Call("process", File.ReadAllBytes("frame.json"));
        Check(Encoding.UTF8.GetString(result) == """{"Ok":{"pending":false}}""");
        Check(Encoding.UTF8.GetString(ep.Call("retire")) == """{"Ok":null}""");
    }
}
