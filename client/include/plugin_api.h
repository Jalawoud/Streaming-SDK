#pragma once
#include <stdint.h>
#include <string.h>

// Versioned public APIs for trusted in-process plugins. Export streaming_get_api_v1
// for each binding with "provides". Return a static table with an ABI version
// and byte size as its first two uint32_t fields, or NULL for an unknown API.
// This entry point must be independent of session startup and thread-safe.
typedef struct {
  uint32_t major, size;
} StreamingApiV1;
typedef const StreamingApiV1 *(*StreamingGetApiV1)(const char *name, const char *api_version);

// The source uses the spelling in the consumer's dependencies. The release
// and the version of an exported API are separate. An entry with no table
// reports a dependency with no exports.
typedef struct {
  uint32_t size;
  const char *source, *release, *name, *api_version;
  const StreamingApiV1 *table;
} StreamingImportV1;
typedef struct {
  uint32_t version, size;
  uint64_t (*frame_clock_us)(void);
} StreamingCoreV1;

// Optional streaming_bind_apis_v1 is called before open, including with count == 0.
// Copy the callbacks you need. Entries, strings and core are borrowed for
// this call only. Exported tables live until your module closes. Return 0 to
// accept. A missing optional dependency contributes no entries.
typedef int32_t (*StreamingBindApisV1)(const char *contract, const StreamingCoreV1 *core,
                               const StreamingImportV1 *imports, uint32_t count);
static inline const StreamingApiV1 *streaming_find_api(const StreamingImportV1 *imports, uint32_t count,
    const char *source, const char *name, uint32_t major, uint32_t size) {
  for (uint32_t i = 0; i < count; ++i) {
    const StreamingImportV1 *item = (const StreamingImportV1 *)((const char *)imports + i * (uint64_t)imports->size);
    if (item->table && !strcmp(source, item->source) && !strcmp(name, item->name)
        && item->table->major == major && item->table->size >= size) return item->table;
  }
  return NULL;
}
