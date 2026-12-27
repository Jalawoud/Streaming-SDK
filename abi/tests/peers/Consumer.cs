using System;
using System.IO;
using System.Text;
using System.Threading;
using Streaming.Sdk;

using var output = Console.OpenStandardOutput();
int sequence = -1;

void Record(string method, ReadOnlySpan<byte> data)
{
    output.Write(Encoding.ASCII.GetBytes($"{method} {data.Length}\n"));
    output.Write(data);
}

byte[] Peer(string method, ReadOnlySpan<byte> data)
{
    Record(method, data);
    byte[] reply = File.ReadAllBytes($"reply{Interlocked.Increment(ref sequence)}");
    if (method == "hooks.enter.wrap")
        Record("hooks.next", Endpoint.Service("hooks.next", data));
    return reply;
}

using var endpoint = new Endpoint(args[0], File.ReadAllBytes("config"), Peer);
for (int i = 1; i < args.Length; ++i)
    Record(args[i], endpoint.Call(args[i], File.ReadAllBytes($"request{i - 1}")));
