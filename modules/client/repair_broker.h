#pragma once
#include "repair_provider.h"

// The path identifies the verified package binding. The ordinary open slot is
// deliberately unusable here, since the table does not carry this identity.
const StreamingMediaV1 *streaming_repair_broker(void);
int streaming_repair_probe(const void *path);
void *streaming_repair_open(const void *path, const StreamingOpenV1 *info);
