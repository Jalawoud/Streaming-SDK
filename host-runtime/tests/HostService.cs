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
        if (!HostService.OwnerMatches(2, 2, "owner", "owner", true, true)) return 9;
        if (HostService.OwnerMatches(2, 3, "owner", "owner", true, true)) return 10;
        if (HostService.OwnerMatches(2, 2, "owner", "other", true, true)) return 11;
        if (HostService.OwnerMatches(2, 2, "owner", "owner", false, true)) return 12;
        if (HostService.OwnerMatches(2, 2, "owner", "owner", true, false)) return 13;
        if (HostService.OwnerMatches(2, 2, null, null, true, true)) return 14;
        return 0;
    }
}
