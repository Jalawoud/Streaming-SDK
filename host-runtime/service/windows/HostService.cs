// Optional .NET Framework service adapter. The product supplies a fixed
// executable and state path. No executable names or arguments come over IPC.
using System;
using System.Diagnostics;
using System.IO;
using System.ServiceProcess;
using System.Threading;

namespace Streaming.Host {
    public sealed class HostService : ServiceBase {
        readonly Func<bool, ProcessStartInfo> prepare;
        readonly string directory;
        readonly bool bootListener;
        readonly ManualResetEvent stop = new ManualResetEvent(false);
        Thread worker;

        public HostService(string name, string state, bool boot, Func<bool, ProcessStartInfo> start) {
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

        void Supervise(bool desktop, Func<bool> stopped) {
            using (var owner = desktop ? Claim("desktop.lock") : null) {
                if (desktop && owner == null) return;
                while (!stopped()) {
                    if (!desktop && DesktopOwnsSession()) { Thread.Sleep(500); continue; }
                    using (var lease = Claim("listener.lock")) {
                        if (lease == null) { Thread.Sleep(250); continue; }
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
                                       (desktop || !DesktopOwnsSession())) {}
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
