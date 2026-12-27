using System.Runtime.InteropServices;
using System.Text;

namespace Streaming.Sdk;

public sealed unsafe partial class Endpoint
{
    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    private static extern int streaming_share_v1(nint source, Bytes name, out nint shared,
        delegate* unmanaged[Cdecl]<nint, Bytes, void> write, nint writer);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    private static extern int streaming_open_shared_v1(Bytes domain, Bytes config, Peer* peer,
        nint* services, nuint count, out nint endpoint,
        delegate* unmanaged[Cdecl]<nint, Bytes, void> write, nint writer);

    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    private static extern void streaming_release_shared_v1(nint service);

    public sealed class Shared : IDisposable
    {
        private sealed class Reference : SafeHandle
        {
            public override bool IsInvalid => handle == 0;

            internal Reference(nint value) : base(0, true) => SetHandle(value);

            protected override bool ReleaseHandle()
            {
                streaming_release_shared_v1(handle);
                return true;
            }
        }

        private readonly Reference reference;

        internal Shared(nint value) => reference = new Reference(value);

        internal nint Acquire()
        {
            bool acquired = false;
            reference.DangerousAddRef(ref acquired);
            return reference.DangerousGetHandle();
        }

        internal void Release() => reference.DangerousRelease();
        public void Dispose() => reference.Dispose();
    }

    public Shared Share(string name)
    {
        EnsureAvailable();
        ObjectDisposedException.ThrowIf(handle == 0, this);
        var key = Encoding.UTF8.GetBytes(name);
        var reply = new Reply();
        var writer = GCHandle.Alloc(reply);
        active = true;
        try
        {
            nint shared;
            fixed (byte* p = key)
                reply.Check(streaming_share_v1(handle, new Bytes(p, key.Length), out shared,
                    &Write, GCHandle.ToIntPtr(writer)));
            return new Shared(shared);
        }
        finally
        {
            active = false;
            writer.Free();
        }
    }
}
