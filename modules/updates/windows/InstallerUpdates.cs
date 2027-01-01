// Windows distribution helper. Never take a URL, digest, path, setup flags or
// executable from the browser, a worker, an IPC peer or the local settings.
using Microsoft.Win32;
using System;
using System.Diagnostics;
using System.IO;
using System.Linq;
using System.Net;
using System.Runtime.Serialization;
using System.Runtime.Serialization.Json;
using System.Security.Cryptography;
using System.Security.Principal;
using System.Text.RegularExpressions;
#if !LINUX_SETUP
using System.Windows.Forms;

[assembly: System.Runtime.Versioning.TargetFramework(".NETFramework,Version=v4.8")]
#endif

namespace Streaming.Distribution {
    internal static class InstallerUpdates {
#if !LINUX_SETUP
        // Product and Version are constants supplied by the distribution build.
        static readonly string Name = Distribution.Product;
        static readonly string Setup = Name + "Setup.exe";
        static readonly string Repo = "Nonary/" + Name;
        static readonly string Key = @"HKEY_CURRENT_USER\Software\Nonary\" + Name + @"\Installer";
        static readonly Version Current = new Version(Distribution.Version);
        internal static Offer Select(Release[] releases, string channel) =>
            Select(releases, channel, Repo, Setup, Current);
#endif
        const int Limit = 512 * 1024 * 1024;
        const string Off = "Off", Stable = "Stable", Preview = "Pre-Release";
        internal sealed class Offer {
            internal Version Version;
            internal Asset File;
            internal bool Prerelease;
        }
#pragma warning disable 0649
        [DataContract]
        public sealed class Release {
            [DataMember] public string tag_name;
            [DataMember] public bool draft, prerelease, immutable;
            [DataMember] public Asset[] assets;
        }
        [DataContract]
        public sealed class Asset {
            [DataMember] public string name, digest, state, browser_download_url;
            [DataMember] public long size;
        }
#pragma warning restore 0649
        internal static Offer Select(Release[] releases, string channel, string repo, string setup, Version current) {
            if (channel != Stable && channel != Preview) return null;
            Offer best = null;
            foreach (var release in releases) {
                // A mutable asset or a tag alone is not an unattended upgrade.
                if (release == null || !release.immutable || release.draft || release.assets == null) continue;
                var tag = release.tag_name ?? "";
                var match = Regex.Match(tag, @"\Av?(\d{1,3}\.\d{1,3}\.\d{1,5})(-[a-zA-Z0-9.-]+)?\z");
                if (!match.Success || (channel == Stable && (release.prerelease || match.Groups[2].Success))) continue;
                Version version;
                if (!Version.TryParse(match.Groups[1].Value, out version) || version <= current ||
                    version.Major > 255 || version.Minor > 255 || version.Build > 65535 ||
                    (best != null && version <= best.Version)) continue;
                var files = release.assets.Where(a => a != null && a.name == setup).ToArray();
                if (files.Length != 1) continue;
                var asset = files[0];
                if (asset.state != "uploaded" || asset.size <= 0 || asset.size > Limit ||
                    !Regex.IsMatch(asset.digest ?? "", @"\Asha256:[0-9a-f]{64}\z") ||
                    asset.browser_download_url != "https://github.com/" + repo + "/releases/download/" + tag + "/" + setup) continue;
                best = new Offer {Version = version, File = asset,
                                  Prerelease = release.prerelease || match.Groups[2].Success};
            }
            return best;
        }
        internal static void Copy(Stream input, Stream output, long limit) {
            var bytes = new byte[65536];
            int n;
            while ((n = input.Read(bytes, 0, bytes.Length)) > 0) {
                limit -= n;
                if (limit < 0) throw new InvalidDataException("Release download is larger than expected.");
                output.Write(bytes, 0, n);
            }
        }
        internal static bool Matches(Stream file, Asset asset) {
            file.Position = 0;
            using (var sha = SHA256.Create())
                return file.Length == asset.size && "sha256:" + BitConverter.ToString(sha.ComputeHash(file)).Replace("-", "").ToLowerInvariant() == asset.digest;
        }
#if !LINUX_SETUP
        static HttpWebResponse Get(string url, bool asset) {
            for (int hop = 0; hop < 3; hop++) {
                var request = (HttpWebRequest)WebRequest.Create(url);
                request.UserAgent = Name + "-Installer/" + Current;
                request.AllowAutoRedirect = false;
                request.Timeout = request.ReadWriteTimeout = 30000;
                var response = (HttpWebResponse)request.GetResponse();
                if (response.StatusCode == HttpStatusCode.OK) return response;
                using (response) {
                    Uri next;
                    if (!asset || !Uri.TryCreate(response.Headers["Location"], UriKind.Absolute, out next) ||
                        next.Scheme != "https" || next.Host != "release-assets.githubusercontent.com" ||
                        !next.IsDefaultPort || next.UserInfo.Length != 0) break;
                    url = next.AbsoluteUri;
                }
            }
            throw new IOException("Unexpected release redirect.");
        }
        internal static Offer ReadOffer(Stream input, string channel) {
            using (var data = new MemoryStream()) {
                Copy(input, data, 8 << 20);
                data.Position = 0;
                return Select((Release[])new DataContractJsonSerializer(typeof(Release[])).ReadObject(data), channel);
            }
        }
        internal static Offer Check(string channel) {
            using (var response = Get("https://api.github.com/repos/" + Repo + "/releases?per_page=30", false))
                return ReadOffer(response.GetResponseStream(), channel);
        }
        static string Channel() { return Registry.GetValue(Key, "Channel", Off) as string ?? Off; }
        static void Apply(Offer offer, string channel) {
            // Only the installed, elevated helper writes to the protected cache.
            // A second invocation after UAC re-fetches all metadata and checks
            // preferences again. Never elevate a download from a user directory.
            if (!new WindowsPrincipal(WindowsIdentity.GetCurrent()).IsInRole(WindowsBuiltInRole.Administrator)) {
                Process.Start(new ProcessStartInfo(Application.ExecutablePath, "/upgrade") { Verb = "runas", UseShellExecute = true });
                return;
            }
            string root = Path.Combine(Environment.GetFolderPath(Environment.SpecialFolder.ProgramFiles), Name + " Setup Cache");
            if ((Directory.CreateDirectory(root).Attributes & FileAttributes.ReparsePoint) != 0) throw new IOException("Invalid setup directory.");
            string pending = Path.Combine(root, Guid.NewGuid().ToString("N") + ".tmp");
            string dest = Path.Combine(root, Setup);
            try {
                using (var response = Get(offer.File.browser_download_url, true))
                using (var file = new FileStream(pending, FileMode.CreateNew, FileAccess.ReadWrite, FileShare.None)) {
                    Copy(response.GetResponseStream(), file, offer.File.size);
                    if (!Matches(file, offer.File)) throw new InvalidDataException("The installer did not match the published SHA-256.");
                }
                if (Channel() != channel) return;
                if (File.Exists(dest)) File.Replace(pending, dest, null); else File.Move(pending, dest);
                using (var locked = File.Open(dest, FileMode.Open, FileAccess.Read, FileShare.Read)) {
                    var info = FileVersionInfo.GetVersionInfo(dest);
                    if (!Matches(locked, offer.File) || info.ProductName != Name || info.FileVersion != offer.Version + ".0")
                        throw new InvalidDataException("Wrong installer product or version.");
                    Process.Start(new ProcessStartInfo(dest, "/install /quiet") { UseShellExecute = false, WorkingDirectory = root });
                }
            } finally { File.Delete(pending); }
        }
        internal static Process WatchParent(int pid) {
            var parent = Process.GetProcessById(pid);
            try {
                // On .NET Framework, WaitForExit alone only borrows a handle for
                // an attached PID. Keep one open before the check so ExitCode
                // remains available even if the launcher exits during the request.
                _ = parent.Handle;
                return parent;
            } catch {
                parent.Dispose();
                throw;
            }
        }
        [STAThread]
        static int Main(string[] args) {
            bool background = args.Length == 2 && args[0] == "/watch";
            try {
                if (args.Length == 0) {
                    using (var form = new Form { Text = Name + " installer updates", Width = 455, Height = 210,
                        StartPosition = FormStartPosition.CenterScreen, FormBorderStyle = FormBorderStyle.FixedDialog, MaximizeBox = false }) {
                        var choice = new ComboBox { Left = 20, Top = 85, Width = 190, DropDownStyle = ComboBoxStyle.DropDownList };
                        choice.Items.AddRange(new[] { Off, Stable, Preview });
                        choice.SelectedIndex = Math.Max(0, choice.Items.IndexOf(Channel()));
                        var save = new Button { Left = 240, Top = 83, Width = 160, Text = "Save", DialogResult = DialogResult.OK };
                        form.Controls.Add(new Label {Left = 20, Top = 18, Width = 395, Height = 60,
                            Text = "Automatically install newer versions of " + Name + " after you close it. Windows may ask for administrator approval. Pre-Release includes test builds. This does not change module updates." });
                        form.Controls.Add(choice); form.Controls.Add(save); form.AcceptButton = save;
                        if (form.ShowDialog() == DialogResult.OK) {
                            Registry.SetValue(Key, "LastCheck", 0L, RegistryValueKind.QWord);
                            Registry.SetValue(Key, "Channel", choice.SelectedItem);
                        }
                    }
                    return 0;
                }
                if (!background && !(args.Length == 1 && args[0] == "/upgrade")) return 87;
                var channel = Channel();
                if (channel != Stable && channel != Preview) return 0;
                if (background) {
                    var last = Registry.GetValue(Key, "LastCheck", 0L);
                    long elapsed = DateTime.UtcNow.Ticks - (last is long ? (long)last : 0);
                    if (elapsed >= 0 && elapsed < TimeSpan.TicksPerDay) return 0;
                    using (var parent = WatchParent(int.Parse(args[1]))) {
                        var available = Check(channel);
                        if (available == null) {
                            if (Channel() == channel) Registry.SetValue(Key, "LastCheck", DateTime.UtcNow.Ticks, RegistryValueKind.QWord);
                            return 0;
                        }
                        parent.WaitForExit();
                        if (parent.ExitCode != 0 || Channel() != channel) return 0;
                    }
                }
                var offer = Check(channel);
                if (offer != null && Channel() == channel) Apply(offer, channel);
                return 0;
            } catch (Exception error) {
                if (!background) MessageBox.Show(error.Message, Name + " update failed");
                return 1;
            }
        }
#endif
    }
}
