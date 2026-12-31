// The trusted presenter owns the graphics API, fixed passes, texture history
// and deadline bounds. The SDK User worker owns every scheduling decision.
// It receives no driver permission, device handles, pixels or shader inputs.
#include "repair_broker.h"
#include "sdk_worker.h"
#include "core-repair/wire.h"
#include <string.h>

static void *missing_identity(const StreamingOpenV1 *info) {
  (void)info;
  return NULL;
}

#define STREAMING_REPAIR_BROKER 1
#ifdef __APPLE__
// Signed external packages use only the ordinary media callback adapter.
// There is no embedded Apple policy process to open or retire.
#define STREAMING_REPAIR_EXTERNAL_ONLY 1
#endif
#define REPAIR_OPEN missing_identity
#ifdef _WIN32
#include "core-repair/plugin.c"
#else
#include "core-repair/opengl.c"
#endif

#ifndef STREAMING_REPAIR_EXTERNAL_ONLY
static void *start_policy(const void *path) {
  void *worker = streaming_sdk_start("core.video-repair.fsr3", path);
  if (!worker) return NULL;
  const RepairRequest hello = {.abi=REPAIR_WIRE_V1};
  const RepairDecision expected = {.abi=REPAIR_WIRE_V1};
  RepairDecision reply;
  if (streaming_sdk_call(worker, &hello, sizeof(hello), &reply, sizeof(reply)) ||
      memcmp(&reply, &expected, sizeof(reply))) {
    streaming_sdk_stop(worker);
    return NULL;
  }
  return worker;
}

int streaming_repair_probe(const void *path) {
  void *worker = start_policy(path);
  if (!worker) return -1;
  streaming_sdk_stop(worker);
  return 0;
}

#endif

void *streaming_repair_policy_open(const StreamingOpenV1 *info, void *owner, StreamingRepairPlanFn plan) {
  if (!owner || !plan) return NULL;
  Repair *repair = open_repair(info);
  if (!repair) return NULL;
  repair->control.owner = owner;
  repair->control.plan = plan;
  return repair;
}

#ifndef STREAMING_REPAIR_EXTERNAL_ONLY
void *streaming_repair_open(const void *path, const StreamingOpenV1 *info) {
  Repair *repair = open_repair(info);
  if (!repair) return NULL;
  repair->control.worker = start_policy(path);
  if (!repair->control.worker) {
    close_repair(repair);
    return NULL;
  }
  return repair;
}
#endif
