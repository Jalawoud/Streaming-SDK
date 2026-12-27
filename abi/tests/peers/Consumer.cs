#nullable enable
using System;
using System.IO;
using System.Runtime.InteropServices;
using System.Text;
using System.Threading;
using Streaming.Sdk;

using var output = Console.OpenStandardOutput();
int sequence = -1;

void Record(string method, ReadOnlySpan<byte> data)
{
    lock (output)
    {
        output.Write(Encoding.ASCII.GetBytes($"{method} {data.Length}\n"));
        output.Write(data);
        output.Flush();
    }
}

byte[] Peer(string method, ReadOnlySpan<byte> data)
{
    Record(method, data);
    byte[] reply = File.ReadAllBytes($"reply{Interlocked.Increment(ref sequence)}");
    if (method == "hooks.enter.wrap")
        Record("hooks.next", Endpoint.Service("hooks.next", data));
    else if (method == "portable.prepare")
    {
        byte[] query = File.ReadAllBytes("portable-service");
        if (query.Length > 0) Record("portable.invoke", Endpoint.Service("portable.invoke", query));
    }
    return reply;
}

InvokePeer? callback = Environment.GetEnvironmentVariable("STREAMING_TEST_NO_PEER") == null ? Peer : null;
using var endpoint = new Endpoint(args[0], File.ReadAllBytes("config"), callback);
unsafe
{
    for (nuint i = 0; ; ++i)
    {
        Slot* slot = Slot.Get(i);
        if (slot == null) break;
        endpoint.BindNative(Marshal.PtrToStringUTF8(slot->Name)!, Marshal.PtrToStringUTF8(slot->Kind)!,
                            slot->Address, slot->Length, typeof(Slot));
    }
}
string? control = Environment.GetEnvironmentVariable("STREAMING_TEST_CONTROL_METHOD");
byte[] ticket = """{"cancellation":true}"""u8.ToArray();
using var steps = Environment.GetEnvironmentVariable("STREAMING_TEST_INTERACTIVE") != null
    ? Console.OpenStandardInput() : null;
for (int i = 1; steps != null || i < args.Length; ++i)
{
    if (steps != null)
    {
        Record("@ready", ReadOnlySpan<byte>.Empty);
        int index = steps.ReadByte();
        if (index < 0) break;
        i = index + 1;
    }
    try
    {
        byte[] input = File.ReadAllBytes($"request{i - 1}");
        const string prefix = "@share.";
        if (args[i].StartsWith(prefix, StringComparison.Ordinal))
        {
            endpoint.Share(args[i][prefix.Length..]).Dispose();
            Record(args[i], ReadOnlySpan<byte>.Empty);
            continue;
        }
        using var controller = args[i] == control ? new Endpoint(args[0], ticket) : null;
        byte[] result = (controller ?? endpoint).Call(args[i], input);
        if (args[i] == "prepare_launch") ticket = result;
        while (result.Length == 0 && args[i] == Environment.GetEnvironmentVariable("STREAMING_TEST_WAIT_METHOD"))
        {
            Thread.Sleep(1);
            result = endpoint.Call(args[i], input);
        }
        Record(args[i], result);
    }
    catch (StreamingException failure)
    {
        Record(args[i], Encoding.UTF8.GetBytes(failure.Message));
        Record("!error", Encoding.ASCII.GetBytes(((int)failure.Status).ToString(
            System.Globalization.CultureInfo.InvariantCulture)));
    }
}

[StructLayout(LayoutKind.Sequential)]
unsafe struct Slot
{
    public nint Name, Kind;
    public void* Address;
    public nuint Length;
    [DllImport("peer_fixture", EntryPoint = "peer_slot")]
    public static extern Slot* Get(nuint index);
}
