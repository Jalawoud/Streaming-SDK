using System.Runtime.CompilerServices;
using System.Runtime.InteropServices;

namespace Streaming.Sdk;

public enum Presentation
{
    Accepted = 1, Skipped = 0, Failed = -1, Invalid = -2, Used = -3, Panic = -4
}

public sealed unsafe partial class Endpoint
{
    [DllImport(Library, CallingConvention = CallingConvention.Cdecl, ExactSpelling = true)]
    private static extern int streaming_present_v1(
        delegate* unmanaged[Cdecl]<nint, delegate* unmanaged[Cdecl]<nint, int>, nint, int> hook,
        nint hookContext, delegate* unmanaged[Cdecl]<nint, int> downstream, nint downstreamContext);

    private sealed class Continuation
    {
        private readonly Thread thread = Thread.CurrentThread;
        internal delegate* unmanaged[Cdecl]<nint, int> Next;
        internal nint Token;

        internal Presentation Submit()
        {
            if (Thread.CurrentThread != thread || Next == null) return Presentation.Invalid;
            return (Presentation)Next(Token);
        }
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static int Hook(nint context, delegate* unmanaged[Cdecl]<nint, int> next, nint token)
    {
        try
        {
            var hook = (Func<Func<Presentation>, Presentation>)GCHandle.FromIntPtr(context).Target!;
            var scope = new Continuation { Next = next, Token = token };
            try { return (int)hook(scope.Submit); }
            finally
            {
                scope.Next = null;
                scope.Token = 0;
            }
        }
        catch { return (int)Presentation.Failed; }
    }

    [UnmanagedCallersOnly(CallConvs = [typeof(CallConvCdecl)])]
    private static int Downstream(nint context)
    {
        try { return (int)((Func<Presentation>)GCHandle.FromIntPtr(context).Target!)(); }
        catch { return (int)Presentation.Failed; }
    }

    public static Presentation Present(Func<Func<Presentation>, Presentation> hook,
        Func<Presentation> downstream)
    {
        ArgumentNullException.ThrowIfNull(hook);
        ArgumentNullException.ThrowIfNull(downstream);
        var handler = GCHandle.Alloc(hook);
        GCHandle sink = default;
        try
        {
            sink = GCHandle.Alloc(downstream);
            return (Presentation)streaming_present_v1(&Hook, GCHandle.ToIntPtr(handler),
                &Downstream, GCHandle.ToIntPtr(sink));
        }
        finally
        {
            if (sink.IsAllocated) sink.Free();
            handler.Free();
        }
    }
}
