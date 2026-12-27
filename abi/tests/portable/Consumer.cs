using System;
using System.IO;
using System.Linq;
using System.Text;
using Streaming.Sdk;

using var endpoint = new Endpoint("portable", File.ReadAllBytes("config"));
using var output = Console.OpenStandardOutput();
var bytes = Encoding.UTF8.GetBytes(args[0]);
var path = GC.AllocateArray<byte>(bytes.Length, pinned: true);
bytes.CopyTo(path, 0);
unsafe
{
    fixed (byte* address = path)
        endpoint.BindNative("module", "portable.library", address, (nuint)path.Length, path);
}
foreach (string method in args.Skip(1))
{
    output.Write(endpoint.Call(method, File.ReadAllBytes(method)));
    if (method == "load") endpoint.Unbind("module");
}
