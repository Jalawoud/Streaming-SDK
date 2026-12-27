using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;
using System.Text;

namespace Streaming.Sdk;

public enum Status { Ok, Invalid, Failed, Unsupported, Busy, Panic }

public sealed class StreamingException(Status status, string diagnostic) : Exception(diagnostic)
{
    public Status Status { get; } = status;
}

public delegate byte[] InvokePeer(string method, ReadOnlySpan<byte> input);

/// <summary>Open, call and dispose synchronously on one thread.</summary>
public sealed unsafe partial class Endpoint : IDisposable
{
    private const string Library = "streaming_abi";
    private readonly Thread owner = Thread.CurrentThread;
    private nint handle;
    private bool active;

    [StructLayout(LayoutKind.Sequential)]
    private readonly struct Bytes(byte* data, int length)
    {
        public readonly byte* Data = data;
        public readonly nuint Length = (nuint)length;
        public ReadOnlySpan<byte> Span => new(Data, checked((int)Length));
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct Peer
    {
        public uint Version, Size;
        public nint Context;
        public delegate* unmanaged[Cdecl]<nint, Bytes, Bytes, delegate* unmanaged[Cdecl]<nint, Bytes, void>, nint, int> Invoke;
        public delegate* unmanaged[Cdecl]<nint, void> Retain, Release;
    }

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    private static extern uint streaming_abi_version();

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    private static extern int streaming_open_v1(Bytes domain, Bytes config, Peer* peer,
        out nint endpoint, delegate* unmanaged[Cdecl]<nint, Bytes, void> write, nint writer);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    private static extern int streaming_call_v1(nint endpoint, Bytes method, Bytes input,
        delegate* unmanaged[Cdecl]<nint, Bytes, void> write, nint writer);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    private static extern int streaming_close_v1(nint endpoint);

    private sealed class Registration(object target, Action? released = null)
    {
        internal readonly object Target = target;
        internal readonly Action? Released = released;
        internal int References = 1;
    }

    private static Registration Lookup(nint context) => (Registration)GCHandle.FromIntPtr(context).Target!;

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static void Retain(nint context) => Interlocked.Increment(ref Lookup(context).References);

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static void Release(nint context)
    {
        // Native code releases a retained registration once. Dropping the temporary
        // reference after a rejected bind must never notify the caller.
        try { Lookup(context).Released?.Invoke(); }
        catch { /* The C lifetime callback cannot unwind or report errors. */ }
        finally { Drop(context); }
    }

    private static void Drop(nint context)
    {
        if (Interlocked.Decrement(ref Lookup(context).References) == 0)
            GCHandle.FromIntPtr(context).Free();
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static int Invoke(nint context, Bytes method, Bytes input,
        delegate* unmanaged[Cdecl]<nint, Bytes, void> write, nint writer)
    {
        try
        {
            var result = ((InvokePeer)Lookup(context).Target)(Encoding.UTF8.GetString(method.Span), input.Span);
            fixed (byte* p = result)
                write(writer, new Bytes(p, result.Length));
            return 0;
        }
        catch (Exception error)
        {
            if (error is StreamingException sdk && sdk.Status != Status.Ok)
            {
                try
                {
                    byte[] diagnostic = Encoding.UTF8.GetBytes(sdk.Message);
                    fixed (byte* p = diagnostic)
                        write(writer, new Bytes(p, diagnostic.Length));
                    return (int)sdk.Status;
                }
                catch { /* Use a fixed log-safe fallback. */ }
            }
            ReadOnlySpan<byte> message = "Managed callback failed"u8;
            fixed (byte* p = message)
                write(writer, new Bytes(p, message.Length));
            return (int)Status.Failed;
        }
    }

    private sealed class Reply
    {
        internal byte[]? Data;
        internal Exception? Failure;

        internal void Check(int code)
        {
            if (Failure != null) throw new InvalidOperationException("Invalid SDK reply", Failure);
            if (code != 0) throw new StreamingException((Status)code,
                Data == null ? $"SDK status {code}" : Encoding.UTF8.GetString(Data));
        }
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static void Write(nint context, Bytes bytes)
    {
        var reply = (Reply)GCHandle.FromIntPtr(context).Target!;
        try { reply.Data = bytes.Span.ToArray(); }
        catch (Exception error) { reply.Failure = error; }
    }

    public static uint AbiVersion => streaming_abi_version();

    public Endpoint(string domain, ReadOnlySpan<byte> config = default, InvokePeer? peer = null)
        : this(domain, config, peer, null) { }

    /// <summary>Notify once when the SDK releases this peer, possibly during open
    /// or after disposal. A failure before native retention sends no notification.</summary>
    public Endpoint(string domain, ReadOnlySpan<byte> config, InvokePeer? peer, Action? peerReleased)
    {
        Open(domain, config, peer, peerReleased, null, 0);
    }

    public Endpoint(ReadOnlySpan<Shared> services, string domain, ReadOnlySpan<byte> config = default,
        InvokePeer? peer = null)
        : this(services, domain, config, peer, null) { }

    /// <summary>Open with shared services and an optional peer release notification.
    /// The notification may run on any thread and must not throw.</summary>
    public Endpoint(ReadOnlySpan<Shared> services, string domain, ReadOnlySpan<byte> config,
        InvokePeer? peer, Action? peerReleased)
    {
        if (services.Length > 65) throw new ArgumentOutOfRangeException(nameof(services));
        // Snapshot references before pinning. A caller may mutate the underlying array.
        var owners = services.ToArray();
        nint* pointers = stackalloc nint[owners.Length];
        int acquired = 0;
        try
        {
            for (; acquired < owners.Length; acquired++)
            {
                ArgumentNullException.ThrowIfNull(owners[acquired]);
                pointers[acquired] = owners[acquired].Acquire();
            }
            Open(domain, config, peer, peerReleased, pointers, (nuint)acquired);
        }
        finally
        {
            while (acquired > 0) owners[--acquired].Release();
        }
    }

    private void Open(string domain, ReadOnlySpan<byte> config, InvokePeer? peer, Action? peerReleased,
        nint* services, nuint count)
    {
        if (peerReleased != null) ArgumentNullException.ThrowIfNull(peer);
        if (AbiVersion != 1) throw new NotSupportedException("Expected Streaming ABI 1");
        var name = Encoding.UTF8.GetBytes(domain);
        var reply = new Reply();
        var writer = GCHandle.Alloc(reply);
        Peer table = default;
        try
        {
            if (peer != null)
            {
                table = new Peer {
                    Version = 1, Size = (uint)sizeof(Peer),
                    Context = GCHandle.ToIntPtr(GCHandle.Alloc(new Registration(peer, peerReleased))),
                    Invoke = &Invoke, Retain = &Retain, Release = &Release
                };
            }
            fixed (byte* key = name, data = config)
            {
                var domainBytes = new Bytes(key, name.Length);
                var configBytes = new Bytes(data, config.Length);
                Peer* callbacks = peer == null ? null : &table;
                reply.Check(services == null
                    ? streaming_open_v1(domainBytes, configBytes, callbacks, out handle,
                        &Write, GCHandle.ToIntPtr(writer))
                    : streaming_open_shared_v1(domainBytes, configBytes, callbacks, services, count,
                        out handle, &Write, GCHandle.ToIntPtr(writer)));
            }
            if (handle == 0) throw new InvalidOperationException("SDK returned a null handle");
        }
        finally
        {
            if (table.Context != 0) Drop(table.Context);
            writer.Free();
        }
    }

    private void EnsureAvailable()
    {
        if (Thread.CurrentThread != owner) throw new InvalidOperationException("Use the opening thread");
        if (active) throw new StreamingException(Status.Busy, "Recursive SDK call");
    }

    public byte[] Call(string method, ReadOnlySpan<byte> input = default)
    {
        EnsureAvailable();
        ObjectDisposedException.ThrowIf(handle == 0, this);
        var name = Encoding.UTF8.GetBytes(method);
        var reply = new Reply();
        var writer = GCHandle.Alloc(reply);
        active = true;
        try
        {
            fixed (byte* key = name, data = input)
                reply.Check(streaming_call_v1(handle, new Bytes(key, name.Length),
                    new Bytes(data, input.Length), &Write, GCHandle.ToIntPtr(writer)));
            return reply.Data ?? throw new InvalidOperationException("Missing SDK reply");
        }
        finally
        {
            active = false;
            writer.Free();
        }
    }

    public void Dispose()
    {
        EnsureAvailable();
        if (handle == 0) return;
        active = true;
        try
        {
            var code = (Status)streaming_close_v1(handle);
            if (code is Status.Ok or Status.Panic) handle = 0;
            if (code != Status.Ok) throw new StreamingException(code, $"Close failed ({code})");
        }
        finally { active = false; }
    }
}
