package streaming

/*
#include "bridge.h"
*/
import "C"

import (
	"runtime"
	"runtime/cgo"
)

const (
	PresentAccepted = C.STREAMING_PRESENT_ACCEPTED
	PresentSkipped  = C.STREAMING_PRESENT_SKIPPED
	PresentFailed   = C.STREAMING_PRESENT_FAILED
	PresentInvalid  = C.STREAMING_PRESENT_INVALID
	PresentUsed     = C.STREAMING_PRESENT_USED
	PresentPanic    = C.STREAMING_PRESENT_PANIC
)

type presentation struct {
	hook       func(next func() int32) int32
	downstream func() int32
}

// Present runs a synchronous presentation hook with a one-shot continuation.
// Keep frame data in the closures. next is only valid inside this hook on
// its own goroutine. A second use returns PresentUsed. Calls from a different
// thread or after return fail with PresentInvalid. Panics become PresentPanic.
func Present(hook func(next func() int32) int32, downstream func() int32) int32 {
	if hook == nil || downstream == nil {
		return PresentInvalid
	}
	runtime.LockOSThread()
	defer runtime.UnlockOSThread()
	h := cgo.NewHandle(presentation{hook, downstream})
	defer h.Delete()
	return int32(C.go_sdk_present(C.uintptr_t(h)))
}

//export goStreamingHook
func goStreamingHook(id C.uintptr_t) (result C.int32_t) {
	defer func() {
		if recover() != nil {
			result = PresentPanic
		}
	}()
	p := cgo.Handle(id).Value().(presentation)
	return C.int32_t(p.hook(func() int32 { return int32(C.go_sdk_next(id)) }))
}

//export goStreamingSubmit
func goStreamingSubmit(id C.uintptr_t) (result C.int32_t) {
	defer func() {
		if recover() != nil {
			result = PresentPanic
		}
	}()
	return C.int32_t(cgo.Handle(id).Value().(presentation).downstream())
}
