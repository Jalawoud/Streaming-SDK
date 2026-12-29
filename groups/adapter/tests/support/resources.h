/* Compile only in a separate measurement run. Keep the example's ordinary
 * request handlers and descriptor. The fixture also accepts one special
 * test input on the direct read entry with no file or storage grants. */
#include "../../examples/helpers.h"
#undef STREAMING_PEER_EXPORT
#define STREAMING_PEER_EXPORT static
#define streaming_peer_query_v1 example_query
#include EXAMPLE_SOURCE
#undef streaming_peer_query_v1

#ifdef _WIN32
#define WIN32_LEAN_AND_MEAN
#define PSAPI_VERSION 2
#include <windows.h>
#include <psapi.h>
static uint64_t ticks(FILETIME time) {
    return ((uint64_t)time.dwHighDateTime << 32) | time.dwLowDateTime;
}
#else
#include <sys/resource.h>
static uint64_t micros(struct timeval time) {
    return (uint64_t)time.tv_sec * 1000000 + time.tv_usec;
}
#endif

static StreamingPeerStatus sample_process(void *instance, const StreamingPeerHostV1 *host,
                                           StreamingPeerBytes operation, StreamingPeerBytes input,
                                           StreamingPeerBuffer *out, StreamingPeerOutcome *why) {
    if (!matches(operation, "read") || !matches(input, "\"test-counters\""))
        return invoke(instance, host, operation, input, out, why);
    uint64_t cpu, peak, cycles = 0, switches = 0;
#ifdef _WIN32
    HANDLE self = GetCurrentProcess();
    FILETIME born, end, kernel, user;
    ULONG64 count;
    PROCESS_MEMORY_COUNTERS memory = {0};
    if (!GetProcessTimes(self, &born, &end, &kernel, &user) ||
        !QueryProcessCycleTime(self, &count) ||
        !K32GetProcessMemoryInfo(self, &memory, sizeof memory)) return STREAMING_PEER_FAILED;
    cpu = (ticks(kernel) + ticks(user)) / 10;
    cycles = count;
    peak = memory.PeakWorkingSetSize;
#else
    struct rusage usage;
    if (getrusage(RUSAGE_SELF, &usage)) return STREAMING_PEER_FAILED;
    cpu = micros(usage.ru_utime) + micros(usage.ru_stime);
    switches = usage.ru_nvcsw + usage.ru_nivcsw;
    peak = (uint64_t)usage.ru_maxrss * 1024;
#endif
    char data[256];
    int n = snprintf(data, sizeof data,
        "{\"cpu_us\":%llu,\"cycles\":%llu,\"switches\":%llu,\"peak_bytes\":%llu}",
        (unsigned long long)cpu, (unsigned long long)cycles,
        (unsigned long long)switches, (unsigned long long)peak);
    if (n <= 0 || (size_t)n >= sizeof data) return STREAMING_PEER_FAILED;
    return reply(out, why, (StreamingPeerBytes){(const uint8_t *)data, (size_t)n});
}

StreamingPeerStatus streaming_peer_query_v1(uint32_t version, size_t size, StreamingPeerV1 *table) {
    StreamingPeerStatus status = example_query(version, size, table);
    if (status == STREAMING_PEER_OK) table->invoke = sample_process;
    return status;
}
