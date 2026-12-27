using System.Text;
using System.Runtime.CompilerServices;
using Streaming.Sdk;

static void Check(bool ok)
{
    if (!ok) throw new Exception("Conformance failure");
}

static void Fails(Action action, Status expected)
{
    try { action(); }
    catch (StreamingException e) when (e.Status == expected && e.Message.Length > 0) { return; }
    throw new Exception($"Expected status {expected}");
}

[MethodImpl(MethodImplOptions.NoInlining)]
static WeakReference TestBridge()
{
    Endpoint? endpoint = null;
    int count = 0;
    InvokePeer peer = (method, bytes) =>
    {
        Check(method == "invoke");
        count++;
        Fails(() => endpoint!.Call("echo"), Status.Busy);
        Fails(() => endpoint!.Dispose(), Status.Busy);
        if (bytes.IsEmpty) throw new StreamingException(Status.Invalid, "missing value");
        if (bytes[0] == 1) throw new Exception("private text");
        return bytes.ToArray().Reverse().ToArray();
    };
    var weak = new WeakReference(peer);
    Fails(() => new Endpoint("missing-domain", peer: peer), Status.Unsupported);
    using (endpoint = new Endpoint("bridge", peer: peer))
    {
        peer = null!;
        GC.Collect();
        Check(weak.IsAlive);
        byte[] data = [0, 255, 42];
        Check(endpoint.Call("echo", data).SequenceEqual(data));
        Check(endpoint.Call("echo").Length == 0);
        Check(endpoint.Call("invoke", data).SequenceEqual(data.Reverse()));
        Fails(() => endpoint.Call("invoke"), Status.Invalid);
        Fails(() => endpoint.Call("unknown"), Status.Unsupported);
        try { endpoint.Call("invoke", [1]); throw new Exception("Expected error"); }
        catch (StreamingException e)
        {
            Check(e.Status == Status.Failed && !e.Message.Contains("private text"));
        }
        Check(endpoint.Call("invoke", data).SequenceEqual(data.Reverse()) && count == 4);
        bool rejected = false;
        var t = new Thread(() =>
        {
            try { endpoint.Call("echo"); }
            catch (InvalidOperationException) { rejected = true; }
        });
        t.Start();
        t.Join();
        Check(rejected);
    }
    endpoint.Dispose();
    try { endpoint.Call("echo"); throw new Exception("Expected disposal"); }
    catch (ObjectDisposedException) { }
    return weak;
}

Check(Endpoint.AbiVersion == 1);
var released = TestBridge();
GC.Collect();
Check(!released.IsAlive);
Console.WriteLine("C# bridge passed");
if (args.Contains("--bridge-only")) return;
using var state = new Endpoint("state", "{}"u8);
Check(state.Call("files.write", """{"area":"temporary","name":"x","data":[0,255,42]}"""u8)
    .AsSpan().SequenceEqual("null"u8));
Check(state.Call("files.read", """{"area":"temporary","name":"x"}"""u8)
    .AsSpan().SequenceEqual("[0,255,42]"u8));
try
{
    state.Call("files.read", """{"area":"temporary","name":"../x"}"""u8);
    throw new Exception("Expected path rejection");
}
catch (StreamingException e) when (e.Status is Status.Invalid or Status.Failed) { }
Console.WriteLine("C# state passed");

if (Environment.GetEnvironmentVariable("STREAMING_VECTORS") is { Length: > 0 } path)
{
    int rows = 0, line = 0;
    foreach (var text in File.ReadLines(path))
    {
        line++;
        if (text.Length == 0) continue;
        var fields = text.Split('\t');
        if (fields.Length != 5 || fields.Any(field => field.Length == 0 || !Ascii.IsValid(field)))
            throw new InvalidDataException($"Malformed vector on line {line}");
        using var endpoint = new Endpoint(fields[0], Encoding.UTF8.GetBytes(fields[1]));
        var reply = endpoint.Call(fields[2], Encoding.UTF8.GetBytes(fields[3]));
        if (!reply.AsSpan().SequenceEqual(Encoding.UTF8.GetBytes(fields[4])))
            throw new InvalidDataException($"Reply mismatch on line {line} ({fields[0]}.{fields[2]})");
        rows++;
    }
    if (rows == 0) throw new InvalidDataException("No conformance vectors");
    Console.WriteLine($"C# passed {rows} shared vectors");
}
