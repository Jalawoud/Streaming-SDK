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
    using (endpoint = new Endpoint(StreamingCatalog.DOMAIN_BRIDGE, peer: peer))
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
TestResources();
TestNativeRelease();
TestPeerRelease();
TestShared();
TestPresentation();
Console.WriteLine("C# bridge passed");
if (args.Contains("--bridge-only")) return;
TestSharedPeerOutlivesSource();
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
    static byte[] Payload(string field) => field == "@empty" ? [] :
        field.StartsWith("@hex:", StringComparison.Ordinal) ? Convert.FromHexString(field[5..]) :
        Encoding.UTF8.GetBytes(field);
    int rows = 0, line = 0;
    foreach (var text in File.ReadLines(path))
    {
        line++;
        if (text.Length == 0) continue;
        var fields = text.Split('\t');
        if (fields.Length != 5 || fields.Any(field => field.Length == 0 || !Ascii.IsValid(field)))
            throw new InvalidDataException($"Malformed vector on line {line}");
        using var endpoint = new Endpoint(fields[0], Encoding.UTF8.GetBytes(fields[1]));
        var reply = endpoint.Call(fields[2], Payload(fields[3]));
        if (!reply.AsSpan().SequenceEqual(Payload(fields[4])))
            throw new InvalidDataException($"Reply mismatch on line {line} ({fields[0]}.{fields[2]})");
        rows++;
    }
    if (rows == 0) throw new InvalidDataException("No conformance vectors");
    Console.WriteLine($"C# passed {rows} shared vectors");
}

static unsafe void TestResources()
{
    byte[] payload = [0, 254, 0, 42];
    using var endpoint = new Endpoint("bridge", peer: (method, input) =>
    {
        Check(method == "borrow" || method == "scoped");
        Check(input.SequenceEqual(Endpoint.ViewBytes("payload")));
        Fails(() => Endpoint.WithNativeView("payload", "missing", (_, _) => { }), Status.Unsupported);
        if (input.IsEmpty) throw new StreamingException(Status.Invalid, "empty payload");
        Endpoint.WithNativeView("payload", "bytes", (address, length) =>
            Check(new ReadOnlySpan<byte>(address, checked((int)length)).SequenceEqual(payload)));
        Fails(() => Endpoint.Service("missing"), Status.Unsupported);
        return method == "scoped" ? Endpoint.Service("echo", input) : input.ToArray();
    });
    endpoint.BindBytes("blob", payload);
    GC.Collect();
    Check(endpoint.Call("resource", "blob"u8).AsSpan().SequenceEqual("4"u8));
    var pinned = BindPinned(endpoint);
    GC.Collect();
    Check(pinned.IsAlive);
    Check(endpoint.Call("resource", "blob"u8).AsSpan().SequenceEqual("2"u8));
    endpoint.Unbind("blob");
    GC.Collect();
    Check(!pinned.IsAlive);
    Fails(() => endpoint.Call("resource", "blob"u8), Status.Invalid);
    Fails(() => endpoint.Call("borrow"), Status.Invalid);
    foreach (var method in new[] { "borrow", "scoped" })
    {
        Check(endpoint.Call(method, payload).SequenceEqual(payload));
        Fails(() => Endpoint.ViewBytes("payload"), Status.Unsupported);
        Fails(() => Endpoint.Service("echo"), Status.Unsupported);
    }
}

static unsafe void TestNativeRelease()
{
    using var endpoint = new Endpoint("bridge");
    var owner = GC.AllocateArray<byte>(1, pinned: true);
    int replaced = 0, rejected = 0, removed = 0, closed = 0;
    fixed (byte* address = owner)
    {
        endpoint.BindNative("blob", "bytes", address, 1, owner, () => replaced++);
        try
        {
            endpoint.BindNative("blob", "bad kind", address, 1, owner, () => rejected++);
            throw new Exception("Expected invalid kind");
        }
        catch (StreamingException e) when (e.Status == Status.Invalid) { }
        Check(rejected == 0 && replaced == 0);
        endpoint.BindNative("blob", "bytes", address, 1, owner, () =>
        {
            removed++;
            throw new Exception("Cleanup failure must stay inside the binding");
        });
        Check(replaced == 1 && removed == 0);
        endpoint.Unbind("blob");
        Check(removed == 1);
        endpoint.BindNative("blob", "bytes", address, 1, owner, () => closed++);
    }
    Check(closed == 0);
    endpoint.Dispose();
    endpoint.Dispose();
    Check(replaced == 1 && rejected == 0 && removed == 1 && closed == 1);
}

static void TestPeerRelease()
{
    using var root = new Endpoint("bridge");
    using var token = root.Share("runtime");
    int released = 0;
    InvokePeer echo = (_, input) => input.ToArray();
    void OnRelease()
    {
        Interlocked.Increment(ref released);
        throw new Exception("Cleanup failure must stay inside the binding");
    }
    // Service validation precedes retention. Domain lookup follows it.
    Fails(() => new Endpoint([token, token], "bridge", default, echo, OnRelease), Status.Invalid);
    Check(released == 0);
    Fails(() => new Endpoint("missing-domain", default, echo, OnRelease), Status.Unsupported);
    Check(released == 1);
    using var gated = new Endpoint([token], "bridge", default, echo, OnRelease);
    Check(gated.Call("invoke", "live"u8).AsSpan().SequenceEqual("live"u8));
    root.Call("runtime.retire");
    Check(released == 2);
    gated.Dispose();
    Fails(() => new Endpoint([token], "bridge", default, echo, OnRelease), Status.Failed);
    Check(released == 2);
}

static void TestSharedPeerOutlivesSource()
{
    int released = 0;
    Thread? releaseThread = null;
    using var source = new Endpoint("desktop", default, (_, input) => input.ToArray(), () =>
    {
        releaseThread = Thread.CurrentThread;
        Interlocked.Increment(ref released);
    });
    using var slot = source.Share("desktop.slot");
    source.Dispose();
    Check(released == 0);
    GC.Collect();
    Task.Run(() =>
    {
        using var receiver = new Endpoint([slot], "desktop");
        slot.Dispose();
        Check(receiver.Call("service.slot", "live"u8).AsSpan().SequenceEqual("live"u8));
        Check(released == 0);
        receiver.Dispose();
        Check(releaseThread == Thread.CurrentThread);
    }).GetAwaiter().GetResult();
    Check(released == 1);
}

static void TestShared()
{
    var tokens = new Endpoint.Shared[66];
    try
    {
        for (int i = 0; i < tokens.Length; ++i)
        {
            using var root = new Endpoint("bridge");
            tokens[i] = root.Share("runtime");
        }
        try { using var extra = new Endpoint(tokens, "bridge"); throw new Exception("Too many services"); }
        catch (ArgumentOutOfRangeException) { }
        using var full = new Endpoint(tokens.AsSpan(0, 65), "bridge");
        Check(full.Call("echo", "full"u8).AsSpan().SequenceEqual("full"u8));
    }
    finally
    {
        foreach (var token in tokens) token?.Dispose();
    }
    using var source = new Endpoint("bridge");
    Fails(() => source.Share("missing"), Status.Unsupported);
    source.Call("set", [255, 0]);
    using var service = source.Share("store");
    Fails(() => new Endpoint([service, service], "bridge"), Status.Invalid);
    using var child = new Endpoint([service], "bridge");
    Check(child.Call("get").AsSpan().SequenceEqual([ (byte)255, (byte)0 ]));
    child.Call("set", "child"u8);
    Check(source.Call("get").AsSpan().SequenceEqual("child"u8));
    source.Dispose();
    Task.Run(() =>
    {
        using var other = new Endpoint([service], "bridge");
        service.Dispose();
        Check(other.Call("get").AsSpan().SequenceEqual("child"u8));
        other.Call("set", "other"u8);
    }).GetAwaiter().GetResult();
    Check(child.Call("get").AsSpan().SequenceEqual("other"u8));
    using var isolated = new Endpoint([], "bridge");
    Check(isolated.Call("get").Length == 0);
    try { using var invalid = new Endpoint([service], "bridge"); throw new Exception("Closed service"); }
    catch (ObjectDisposedException) { }
}

static void TestPresentation()
{
    int count = 0;
    Func<Presentation>? expired = null;
    Presentation Sink() { count++; return Presentation.Accepted; }
    Check(Endpoint.Present(next =>
    {
        expired = next;
        Check(Task.Run(next).GetAwaiter().GetResult() == Presentation.Invalid);
        Check(next() == Presentation.Accepted);
        Check(next() == Presentation.Used);
        return Presentation.Accepted;
    }, Sink) == Presentation.Accepted);
    Check(expired!() == Presentation.Invalid);
    Check(Endpoint.Present(_ => Presentation.Skipped, Sink) == Presentation.Skipped);
    Check(Endpoint.Present(_ => throw new Exception(), Sink) == Presentation.Failed);
    Check(Endpoint.Present(next => next(), () => throw new Exception()) == Presentation.Failed);
    Check(Endpoint.Present(next => next(), () => (Presentation)(-47)) == (Presentation)(-47));
    Check(Endpoint.Present(_ => (Presentation)2, Sink) == Presentation.Invalid);
    Check(count == 1);
}

[MethodImpl(MethodImplOptions.NoInlining)]
static unsafe WeakReference BindPinned(Endpoint endpoint)
{
    var owner = GC.AllocateArray<byte>(2, pinned: true);
    fixed (byte* address = owner)
        endpoint.BindNative("blob", "bytes", address, 2, owner);
    Fails(() =>
    {
        fixed (byte* address = owner)
            endpoint.BindNative("blob", "wrong kind", address, 2, owner);
    }, Status.Invalid);
    return new WeakReference(owner);
}
