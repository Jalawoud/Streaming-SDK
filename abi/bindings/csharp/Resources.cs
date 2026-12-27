using System.Runtime.InteropServices;
using System.Text;

namespace Streaming.Sdk;

public unsafe delegate void NativeView(void* address, nuint length);

public sealed unsafe partial class Endpoint
{
    [StructLayout(LayoutKind.Sequential)]
    private struct Resource
    {
        public uint Version, Size;
        public Bytes Kind;
        public void* Address;
        public nuint Length;
        public nint Context;
        public delegate* unmanaged[Cdecl]<nint, void> Retain, Release;
    }

    [StructLayout(LayoutKind.Sequential)]
    private struct View
    {
        public void* Address;
        public nuint Length;
    }

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    private static extern int streaming_bind_v1(nint endpoint, Bytes name, Resource* resource,
        delegate* unmanaged[Cdecl]<nint, Bytes, void> write, nint writer);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    private static extern int streaming_view_v1(Bytes name, Bytes kind, out View view);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    private static extern int streaming_service_v1(Bytes method, Bytes input,
        delegate* unmanaged[Cdecl]<nint, Bytes, void> write, nint writer);

    public void BindBytes(string name, ReadOnlySpan<byte> bytes)
    {
        // Even an empty resource must have a non-null address.
        var copy = GC.AllocateArray<byte>(Math.Max(1, bytes.Length), pinned: true);
        bytes.CopyTo(copy);
        fixed (byte* address = copy)
            BindNative(name, "bytes", address, (nuint)bytes.Length, copy);
    }

    /// <summary>Trusted registrations only. The owner must keep address valid, correctly
    /// typed and synchronized until its last native reference is gone.</summary>
    public void BindNative(string name, string kind, void* address, nuint length, object owner)
        => BindNativeCore(name, kind, address, length, owner, null);

    /// <summary>Notify the owner once after the last native use, possibly on another
    /// thread after disposal. A rejected registration does not invoke release.
    /// The owner stays rooted during release. The callback must not throw.</summary>
    public void BindNative(string name, string kind, void* address, nuint length, object owner,
        Action release)
    {
        ArgumentNullException.ThrowIfNull(release);
        BindNativeCore(name, kind, address, length, owner, release);
    }

    private void BindNativeCore(string name, string kind, void* address, nuint length, object owner,
        Action? release)
    {
        ArgumentNullException.ThrowIfNull(owner);
        var kindBytes = Encoding.UTF8.GetBytes(kind);
        fixed (byte* type = kindBytes)
        {
            var resource = new Resource {
                Version = 1, Size = (uint)sizeof(Resource), Kind = new Bytes(type, kindBytes.Length),
                Address = address, Length = length,
                Context = GCHandle.ToIntPtr(GCHandle.Alloc(new Registration(owner, release))),
                Retain = &Retain, Release = &Release
            };
            try { Bind(name, &resource); }
            finally { Drop(resource.Context); }
        }
    }

    public void Unbind(string name) => Bind(name, null);

    private void Bind(string name, Resource* resource)
    {
        EnsureAvailable();
        ObjectDisposedException.ThrowIf(handle == 0, this);
        var key = Encoding.UTF8.GetBytes(name);
        var reply = new Reply();
        var writer = GCHandle.Alloc(reply);
        active = true;
        try
        {
            fixed (byte* p = key)
                reply.Check(streaming_bind_v1(handle, new Bytes(p, key.Length), resource,
                    &Write, GCHandle.ToIntPtr(writer)));
        }
        finally
        {
            active = false;
            writer.Free();
        }
    }

    private static View Borrow(string name, string kind)
    {
        var key = Encoding.UTF8.GetBytes(name);
        var type = Encoding.UTF8.GetBytes(kind);
        fixed (byte* p = key, k = type)
        {
            var status = (Status)streaming_view_v1(new Bytes(p, key.Length), new Bytes(k, type.Length),
                out var view);
            if (status != Status.Ok) throw new StreamingException(status, $"View unavailable ({status})");
            return view;
        }
    }

    public static byte[] ViewBytes(string name)
    {
        var view = Borrow(name, "bytes");
        return new ReadOnlySpan<byte>(view.Address, checked((int)view.Length)).ToArray();
    }

    /// <summary>Trusted access only. Never retain, transfer or close the borrowed pointer.</summary>
    public static void WithNativeView(string name, string kind, NativeView inspect)
    {
        var view = Borrow(name, kind);
        inspect(view.Address, view.Length);
    }

    public static byte[] Service(string method, ReadOnlySpan<byte> input = default)
    {
        var key = Encoding.UTF8.GetBytes(method);
        var reply = new Reply();
        var writer = GCHandle.Alloc(reply);
        try
        {
            fixed (byte* p = key, data = input)
                reply.Check(streaming_service_v1(new Bytes(p, key.Length), new Bytes(data, input.Length),
                    &Write, GCHandle.ToIntPtr(writer)));
            return reply.Data ?? throw new InvalidOperationException("Missing service reply");
        }
        finally { writer.Free(); }
    }
}
