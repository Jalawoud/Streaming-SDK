// The Python setup owns transport and presentation. Compile the very same
// Select, Copy and Matches methods as the Windows bootstrapper and updater.
using System;
using System.IO;
using System.Text.Json;
using System.Text.Json.Serialization;
using Updates = Streaming.Distribution.InstallerUpdates;

namespace Streaming.Distribution {
    [JsonSourceGenerationOptions(IncludeFields = true)]
    [JsonSerializable(typeof(Updates.Release[]))]
    internal partial class Feed : JsonSerializerContext { }

    internal static class Program {

        // Read the page again for verification. Do not accept a caller-selected
        // digest as a replacement for the offer selected from that page.
        static int Main(string[] args) {
            try {
                if (args.Length is not (3 or 4) || args[0] is not ("Tsuki" or "Amaterasu") ||
                    args[2] is not ("Stable" or "Pre-Release")) return 2;
                using var data = new MemoryStream();
                Updates.Copy(Console.OpenStandardInput(), data, 8 << 20);
                data.Position = 0;
                var releases = JsonSerializer.Deserialize(data, Feed.Default.ReleaseArray);
                if (releases == null || releases.Length > 100) return 2;
                var offer = Updates.Select(releases, args[2], "Nonary/" + args[0],
                                           args[0] + "Setup.run", new Version(args[1]));
                if (args.Length == 4) {
                    using var file = File.OpenRead(args[3]);
                    return offer != null && Updates.Matches(file, offer.File) ? 0 : 3;
                }
                Console.WriteLine(releases.Length);
                if (offer != null) {
                    Console.WriteLine(offer.Version);
                    Console.WriteLine(offer.Prerelease ? "Pre-Release" : "Stable");
                    Console.WriteLine(offer.File.size);
                    Console.WriteLine(offer.File.browser_download_url);
                }
                return 0;
            } catch (Exception) {
                return 2;
            }
        }
    }
}
