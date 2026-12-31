// Compile with service/windows/HostService.cs and System.ServiceProcess.dll.
// No service registration, live WTS session or administrator access needed.
using Streaming.Host;

static class ConsolePolicyTests {
    static int Main() {
        if (!HostService.SignedOut(2, 2, "", 0)) return 1;
        if (HostService.SignedOut(0, 0, "", 0)) return 2;
        if (HostService.SignedOut(uint.MaxValue, uint.MaxValue, "", 0)) return 3;
        if (HostService.SignedOut(1, 3, "", 0)) return 4;
        if (HostService.SignedOut(1, 1, "owner", 0)) return 5;
        if (HostService.SignedOut(1, 1, null, 0)) return 6;
        if (HostService.SignedOut(1, 1, "", 2)) return 7;
        if (HostService.SignedOut(1, 1, "", -1)) return 8;
        return 0;
    }
}
