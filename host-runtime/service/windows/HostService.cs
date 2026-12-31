// Optional .NET Framework service adapter. The product supplies a fixed
// executable and state path. No executable names or arguments come over IPC.
using System;
using System.Diagnostics;
using System.ComponentModel;
using System.Runtime.InteropServices;
using System.Security.Principal;
using System.Text;
using System.IO;
using System.ServiceProcess;
using System.Threading;

namespace Streaming.Host {
    public sealed class HostService : ServiceBase {
        readonly Func<bool, ProcessStartInfo> prepare;
        readonly Func<ProcessStartInfo> login;
        readonly string directory;
        readonly bool bootListener;
        readonly ManualResetEvent stop = new ManualResetEvent(false);
        Thread worker;

        public HostService(string name, string state, bool boot, Func<bool, ProcessStartInfo> start,
                           Func<ProcessStartInfo> signIn = null) {
            login = signIn;
            ServiceName = name;
            CanShutdown = true;
            directory = state;
            prepare = start;
            bootListener = boot;
        }

        protected override void OnStart(string[] args) {
            if (!bootListener) return;
            worker = new Thread(() => {
                try { Supervise(false, () => stop.WaitOne(0)); }
                catch (Exception error) {
                    EventLog.WriteEntry(error.Message, EventLogEntryType.Error);
                    ExitCode = 1;
                    Stop();
                }
            });
            worker.IsBackground = true;
            worker.Start();
        }

        protected override void OnShutdown() { OnStop(); }
        protected override void OnStop() {
            stop.Set();
            if (worker != Thread.CurrentThread && worker != null && !worker.Join(16000))
                throw new System.TimeoutException("The streaming host has not retired.");
        }

        // The logged-in owner runs this via a Task Scheduler interactive
        // principal. Only the enrolled account receives the task. No account
        // password, desktop token or executable is exchanged with the service.
        public void RunDesktop() {
            using (var service = new ServiceController(ServiceName)) {
                service.WaitForStatus(ServiceControllerStatus.Running, TimeSpan.FromSeconds(45));
                Supervise(true, () => {
                    service.Refresh();
                    return service.Status != ServiceControllerStatus.Running;
                });
            }
        }

        // A handle, not an on-disk flag, represents desktop ownership. Both
        // files live in the product's Administrators/SYSTEM-only directory.
        // A crash or logout releases the handle even without cleanup code.
        FileStream Claim(string name) {
            try {
                return new FileStream(Path.Combine(directory, name), FileMode.OpenOrCreate,
                    FileAccess.ReadWrite, FileShare.None);
            } catch (IOException ex) when ((ex.HResult & 0xffff) == 32) { return null; }
        }

        bool DesktopOwnsSession() {
            using (var probe = Claim("desktop.lock")) return probe == null;
        }

        // Session 0 cannot capture a console. Use only this installed
        // service's own identity, and only on a signed-out local console.
        // Never open another process's token or reassign a user session.
        internal static bool SignedOut(uint id, uint current, string user, int protocol) {
            return id != 0 && id != uint.MaxValue && id == current &&
                user == String.Empty && protocol == 0;
        }

        static uint LoginConsole() {
            uint id = WTSGetActiveConsoleSessionId();
            if (id == 0 || id == uint.MaxValue) return 0;
            IntPtr data;
            int bytes;
            if (!WTSQuerySessionInformation(IntPtr.Zero, id, 5, out data, out bytes)) return 0;
            string user;
            try { user = bytes >= 2 ? Marshal.PtrToStringUni(data) : null; }
            finally { WTSFreeMemory(data); }
            if (user != String.Empty ||
                !WTSQuerySessionInformation(IntPtr.Zero, id, 16, out data, out bytes)) return 0;
            int protocol;
            try { protocol = bytes == 2 ? Marshal.ReadInt16(data) : -1; }
            finally { WTSFreeMemory(data); }
            return SignedOut(id, WTSGetActiveConsoleSessionId(), user, protocol) ? id : 0;
        }

        // Cross-session handle inheritance is unavailable. Start a fixed
        // copy of this adapter in the console and create the lifetime pipe
        // there. The adapter neither displays a window nor accepts IPC.
        void StartLogin(uint session, Func<bool> stopped) {
            string path = System.Reflection.Assembly.GetEntryAssembly().Location;
            IntPtr service, primary;
            const uint duplicate = 2, query = 8, assignPrimary = 1, adjustSession = 256;
            if (!OpenProcessToken(GetCurrentProcess(), duplicate, out service))
                throw new Win32Exception();
            try {
                if (!DuplicateTokenEx(service, duplicate | query | assignPrimary | adjustSession,
                    IntPtr.Zero, 2, 1, out primary)) throw new Win32Exception();
            } finally { CloseHandle(service); }
            ProcessInfo child;
            try {
                const int tokenSessionId = 12;
                if (!SetTokenInformation(primary, tokenSessionId, ref session, 4))
                    throw new Win32Exception();
                var startup = new Startup();
                startup.size = Marshal.SizeOf(typeof(Startup));
                startup.desktop = @"winsta0\Winlogon";
                if (stopped() || LoginConsole() != session) return;
                if (!CreateProcessAsUser(primary, path, new StringBuilder("\"" + path + "\" --login"),
                    IntPtr.Zero, IntPtr.Zero, false, 0x08000000, IntPtr.Zero,
                    Path.GetDirectoryName(path), ref startup, out child)) throw new Win32Exception();
            } finally { CloseHandle(primary); }
            CloseHandle(child.thread);
            try {
                while (WaitForSingleObject(child.process, 200) == 258 && !stopped() &&
                       !DesktopOwnsSession() && LoginConsole() == session) {}
                if (WaitForSingleObject(child.process, 5000) == 258) {
                    TerminateProcess(child.process, 1);
                    WaitForSingleObject(child.process, 2000);
                }
            } finally { CloseHandle(child.process); }
        }

        public void RunLogin() {
            using (var identity = WindowsIdentity.GetCurrent())
            using (var current = Process.GetCurrentProcess())
            using (var service = new ServiceController(ServiceName)) {
                uint session = (uint)current.SessionId;
                if (!identity.IsSystem || login == null || session == 0 ||
                    LoginConsole() != session || !Running(service)) return;
                var start = login();
                if (start.Arguments.IndexOf(" --supervised --greeter-client ", StringComparison.Ordinal) < 0)
                    throw new InvalidOperationException("Missing restricted host options");
                start.UseShellExecute = false;
                start.RedirectStandardInput = true;
                start.CreateNoWindow = true;
                using (var host = Process.Start(start)) {
                    try {
                        while (!host.WaitForExit(100) && Running(service) &&
                               LoginConsole() == session && !DesktopOwnsSession()) {}
                    } finally {
                        host.StandardInput.Close();
                        if (!host.WaitForExit(2500)) {
                            host.Kill();
                            host.WaitForExit(1000);
                        }
                    }
                }
            }
        }

        static bool Running(ServiceController service) {
            service.Refresh();
            return service.Status == ServiceControllerStatus.Running;
        }

        [StructLayout(LayoutKind.Sequential, CharSet=CharSet.Unicode)]
        struct Startup {
            public int size;
            public string reserved, desktop, title;
            public int x, y, width, height, cols, rows, fill, flags;
            public short show, length;
            public IntPtr data, input, output, error;
        }
        [StructLayout(LayoutKind.Sequential)]
        struct ProcessInfo {
            public IntPtr process, thread;
            public uint processId, threadId;
        }
        [DllImport("kernel32.dll")] static extern uint WTSGetActiveConsoleSessionId();
        [DllImport("wtsapi32.dll", CharSet=CharSet.Unicode)]
        static extern bool WTSQuerySessionInformation(IntPtr server, uint id, int kind, out IntPtr data, out int bytes);
        [DllImport("wtsapi32.dll")] static extern void WTSFreeMemory(IntPtr data);
        [DllImport("kernel32.dll")] static extern IntPtr GetCurrentProcess();
        [DllImport("kernel32.dll")] static extern bool CloseHandle(IntPtr handle);
        [DllImport("kernel32.dll")] static extern uint WaitForSingleObject(IntPtr handle, uint millis);
        [DllImport("kernel32.dll")] static extern bool TerminateProcess(IntPtr process, uint code);
        [DllImport("advapi32.dll", SetLastError=true)]
        static extern bool OpenProcessToken(IntPtr process, uint rights, out IntPtr token);
        [DllImport("advapi32.dll", SetLastError=true)]
        static extern bool DuplicateTokenEx(IntPtr token, uint rights, IntPtr attributes,
            int level, int type, out IntPtr primary);
        [DllImport("advapi32.dll", SetLastError=true)]
        static extern bool SetTokenInformation(IntPtr token, int kind, ref uint session, int length);
        [DllImport("advapi32.dll", SetLastError=true, CharSet=CharSet.Unicode)]
        static extern bool CreateProcessAsUser(IntPtr token, string application, StringBuilder command,
            IntPtr processAttrs, IntPtr threadAttrs, bool inherit, uint flags, IntPtr environment,
            string directory, ref Startup startup, out ProcessInfo process);

        void Supervise(bool desktop, Func<bool> stopped) {
            using (var owner = desktop ? Claim("desktop.lock") : null) {
                if (desktop && owner == null) return;
                while (!stopped()) {
                    if (!desktop && DesktopOwnsSession()) { Thread.Sleep(500); continue; }
                    using (var lease = Claim("listener.lock")) {
                        if (lease == null) { Thread.Sleep(250); continue; }
                        uint session = desktop || login == null ? 0 : LoginConsole();
                        if (session != 0) {
                            try { StartLogin(session, stopped); }
                            catch (Win32Exception error) {
                                EventLog.WriteEntry(error.Message, EventLogEntryType.Warning);
                            }
                            if (!stopped()) Thread.Sleep(1000);
                            continue;
                        }
                        var start = prepare(desktop);
                        start.UseShellExecute = false;
                        start.RedirectStandardInput = true;
                        start.CreateNoWindow = true;
                        string required = desktop ? "--supervised" : "--discovery-only";
                        if (Array.IndexOf(start.Arguments.Split(' '), required) < 0)
                            throw new InvalidOperationException("Missing host lifetime option");
                        using (var process = Process.Start(start)) {
                            try {
                                while (!process.WaitForExit(500) && !stopped() &&
                                       (desktop || (!DesktopOwnsSession() && (login == null || LoginConsole() == 0)))) {}
                            } finally {
                                process.StandardInput.Close();
                                if (!process.WaitForExit(10000)) {
                                    process.Kill();
                                    process.WaitForExit(3000);
                                }
                            }
                        }
                    }
                    if (!stopped()) Thread.Sleep(1000);
                }
            }
        }
    }
}
