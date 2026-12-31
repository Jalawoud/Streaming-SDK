using System;
using System.Diagnostics;
using System.IO;
using System.Linq;
using I = Streaming.Distribution.InstallerUpdates;
namespace Streaming.Distribution {
    internal static class InstallerTests {
        static void Expect(bool value) { if (!value) throw new Exception("installer test failed"); }
        static I.Release Make(string version) {
            string product = Distribution.Product;
            return new I.Release { tag_name = version, immutable = true, assets = new[] {new I.Asset {
                name = product + "Setup.exe", state = "uploaded", digest = "sha256:ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad", size = 3,
                browser_download_url = "https://github.com/Nonary/" + product + "/releases/download/" + version + "/" + product + "Setup.exe" }} };
        }
        static void CheckFeed() {
            // An empty release array never asks .NET Framework for the nested contracts.
            var asset = Make("v80.1.0").assets[0];
            string json = "[{\"tag_name\":\"v80.1.0\",\"draft\":false,\"prerelease\":false,\"immutable\":true,"
                + "\"assets\":[{\"name\":\"" + asset.name + "\",\"state\":\"uploaded\",\"size\":3,"
                + "\"digest\":\"" + asset.digest + "\",\"browser_download_url\":\"" + asset.browser_download_url + "\"}]}]";
            using (var feed = new MemoryStream(System.Text.Encoding.UTF8.GetBytes(json))) {
                var offer = I.ReadOffer(feed, "Stable");
                Expect(offer != null && offer.Version == new Version("80.1.0"));
                Expect(offer.File.digest == asset.digest && offer.File.size == asset.size);
            }
            foreach (var invalid in new [] {"draft", "prerelease"}) {
                string flagged = json.Replace(invalid + "\":false", invalid + "\":true");
                using (var feed = new MemoryStream(System.Text.Encoding.UTF8.GetBytes(flagged)))
                    Expect(I.ReadOffer(feed, "Stable") == null);
            }
        }
        static void CheckAttachedExit(int code) {
            var info = new ProcessStartInfo(typeof(InstallerTests).Assembly.Location, "--exit-test " + code) {
                UseShellExecute = false, RedirectStandardInput = true, CreateNoWindow = true
            };
            using (var child = Process.Start(info))
            using (var attached = I.WatchParent(child.Id)) {
                child.StandardInput.Close();
                Expect(attached.WaitForExit(10000));
                Expect(attached.ExitCode == code);
            }
        }
        static void Main(string[] args) {
            if (args.Length == 2 && args[0] == "--exit-test") {
                Console.ReadLine();
                Environment.ExitCode = int.Parse(args[1]);
                return;
            }
            CheckAttachedExit(0);
            CheckAttachedExit(17);
            CheckFeed();
            var release = Make("v80.1.0");
            var preview = Make("v80.2.0-beta.1");
            var list = new [] {Make("v0.0.1"), preview, release, Make(Distribution.Version)};
            Expect(I.Select(list, "Off") == null);
            Expect(I.Select(list, "Stable").File == release.assets[0]);
            Expect(I.Select(list, "Pre-Release").File == preview.assets[0]);
            preview.prerelease = true;
            release.immutable = false;
            Expect(I.Select(list, "Stable") == null);
            release.immutable = true;
            foreach (Action<I.Release> change in new Action<I.Release>[] {
                r => r.draft = true, r => r.prerelease = true, r => r.assets[0].browser_download_url += "?spoof",
                r => r.assets[0].size = long.MaxValue, r => r.assets[0].name = "Other.exe", r => r.assets[0].digest = null,
                r => r.assets = r.assets.Concat(r.assets).ToArray() }) {
                var bad = Make("v80.1.0"); change(bad); Expect(I.Select(new[] {bad}, "Stable") == null);
            }
            var bytes = new MemoryStream(new byte[] {97,98,99});
            Expect(I.Matches(bytes,release.assets[0]));
            bytes.Position = 0;
            try { I.Copy(bytes,new MemoryStream(),2); throw new Exception("oversize accepted"); }
            catch (InvalidDataException) {}
            bytes.Position = 0; bytes.WriteByte(0);
            Expect(!I.Matches(bytes,release.assets[0]));
            if (args.Contains("--live")) I.Check("Stable");
            Console.WriteLine(Distribution.Product + " installer update checks passed");
        }
    }
}
