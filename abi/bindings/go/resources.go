package streaming

/*
#include "bridge.h"
*/
import "C"

import (
	"runtime"
	"runtime/cgo"
	"sync"
	"unsafe"
)

// BindBytes copies data into SDK-owned storage under kind "bytes". The copy
// lives until the last native use, including uses after replacement or Close.
func (e *Endpoint) BindBytes(name string, data []byte) error {
	var ptr unsafe.Pointer
	if len(data) == 0 {
		ptr = C.malloc(1) // All native addresses must be non-null.
	} else {
		ptr = C.CBytes(data)
	}
	return e.UnsafeBindNative(name, "bytes", ptr, uintptr(len(data)), func() { C.free(ptr) })
}

// UnsafeBindNative installs a trusted native resource. The address must denote
// a live object of exactly the advertised kind and length (zero for opaque
// handles). Never construct the pointer or its kind from untrusted input.
// Use native memory or keep eligible Go memory pinned with runtime.Pinner.
// The required release closure must retain all owners and release them safely
// on any thread. For a non-nil release, this method consumes one reference
// even on failure. Release runs once after the last use, possibly after Close.
func (e *Endpoint) UnsafeBindNative(name, kind string, address unsafe.Pointer, length uintptr, release func()) error {
	return e.bindOwned(name, kind, address, length, 0, release)
}

func descriptorKind(kind string) bool { return kind == "dmabuf.fd" || kind == "sync.fd" }

// UnsafeBindFD binds a trusted DMA-BUF or sync descriptor, including fd zero.
// The owner must keep fd open until release, as for UnsafeBindNative.
func (e *Endpoint) UnsafeBindFD(name, kind string, fd int, release func()) error {
	var token uintptr
	if descriptorKind(kind) && fd >= 0 && fd <= 1<<31-1 {
		token = uintptr(fd) + 1
	}
	return e.bindOwned(name, kind, nil, 0, token, release)
}

func (e *Endpoint) bindOwned(name, kind string, address unsafe.Pointer, length, token uintptr, release func()) error {
	if release == nil {
		return &Error{Invalid, "missing native resource owner"}
	}
	cb := &callback{resource: release}
	cb.refs.Store(1)
	id := C.uintptr_t(cgo.NewHandle(cb))
	defer cb.drop(cgo.Handle(id))
	if token == 0 && (address == nil || descriptorKind(kind)) {
		return &Error{Invalid, "missing native resource address"}
	}
	return e.bind([]byte(name), []byte(kind), address, length, token, id)
}

// Unbind removes the named slot. In-flight uses keep their own references.
func (e *Endpoint) Unbind(name string) error {
	return e.bind([]byte(name), nil, nil, 0, 0, 0)
}

func (e *Endpoint) bind(name, kind []byte, address unsafe.Pointer, length, token uintptr, id C.uintptr_t) error {
	_, err := e.send(func(endpoint *C.streaming_endpoint) response {
		var diag []byte
		h := cgo.NewHandle(&diag)
		defer h.Delete()
		status := C.go_sdk_bind(endpoint, bytesPtr(name), C.size_t(len(name)), bytesPtr(kind), C.size_t(len(kind)), address, C.size_t(length), C.uintptr_t(token), id, C.uintptr_t(h))
		if status != C.STREAMING_OK {
			return response{err: &Error{int32(status), string(diag)}}
		}
		return response{}
	})
	return err
}

// ViewBytes returns an owned copy of the current peer callback's named byte view.
func ViewBytes(name string) ([]byte, error) {
	var data []byte
	err := UnsafeWithView(name, "bytes", func(address unsafe.Pointer, length uintptr) error {
		if length > uintptr(^uint(0)>>1) || address == nil && length != 0 {
			return &Error{Invalid, "invalid byte view"}
		}
		data = append([]byte(nil), unsafe.Slice((*byte)(address), int(length))...)
		return nil
	})
	return data, err
}

// UnsafeWithView lends a typed native pointer only to use, synchronously
// inside the granting peer callback. The caller must know the exact layout,
// synchronization and bounds of the named kind. Do not save, transfer,
// close or rebind the address. All work must finish before use returns.
func UnsafeWithView(name, kind string, use func(unsafe.Pointer, uintptr) error) error {
	if use == nil || descriptorKind(kind) {
		return &Error{Invalid, "expected pointer view consumer"}
	}
	return withView(name, kind, nil, use)
}

// UnsafeWithFD lends a DMA-BUF or sync descriptor for one synchronous callback.
// Do not close it or keep it after use returns.
func UnsafeWithFD(name, kind string, use func(int) error) error {
	if use == nil || !descriptorKind(kind) {
		return &Error{Invalid, "expected descriptor view consumer"}
	}
	var token C.uintptr_t
	return withView(name, kind, &token, func(_ unsafe.Pointer, length uintptr) error {
		if token == 0 || token > 1<<31 || length != 0 {
			return &Error{Invalid, "invalid descriptor view"}
		}
		return use(int(token - 1))
	})
}

func withView(name, kind string, token *C.uintptr_t, use func(unsafe.Pointer, uintptr) error) error {
	runtime.LockOSThread()
	defer runtime.UnlockOSThread()
	n, k := []byte(name), []byte(kind)
	var view C.streaming_view
	status := C.go_sdk_view(bytesPtr(n), C.size_t(len(n)), bytesPtr(k), C.size_t(len(k)), &view, token)
	if status != C.STREAMING_OK {
		return &Error{int32(status), "native view unavailable"}
	}
	return use(view.address, uintptr(view.len))
}

// Service invokes an explicitly granted reverse operation synchronously.
// Call it directly from the peer callback, never from a different goroutine.
func Service(method string, input []byte) ([]byte, error) {
	var output []byte
	h := cgo.NewHandle(&output)
	defer h.Delete()
	m := []byte(method)
	status := C.go_sdk_service(bytesPtr(m), C.size_t(len(m)), bytesPtr(input), C.size_t(len(input)), C.uintptr_t(h))
	if status != C.STREAMING_OK {
		return nil, &Error{int32(status), string(output)}
	}
	return output, nil
}

// Shared is an opaque, independently owned service capability. Always Close
// it after use. Concurrent OpenShared calls each hold a temporary reference.
type Shared struct{ state *sharedState }

type sharedState struct {
	mu     sync.Mutex
	handle *C.streaming_shared
	pins   int
	closed bool
}

// Share exports one named service. It may outlive the source endpoint.
func (e *Endpoint) Share(name string) (*Shared, error) {
	n := []byte(name)
	var out *C.streaming_shared
	_, err := e.send(func(endpoint *C.streaming_endpoint) response {
		var diag []byte
		h := cgo.NewHandle(&diag)
		defer h.Delete()
		status := C.go_sdk_share(endpoint, bytesPtr(n), C.size_t(len(n)), &out, C.uintptr_t(h))
		if status != C.STREAMING_OK {
			return response{err: &Error{int32(status), string(diag)}}
		}
		return response{}
	})
	if err != nil {
		return nil, err
	}
	return &Shared{&sharedState{handle: out, pins: 1}}, nil
}

func (s *Shared) pin() *C.streaming_shared {
	if s == nil || s.state == nil {
		return nil
	}
	state := s.state
	state.mu.Lock()
	defer state.mu.Unlock()
	if state.closed {
		return nil
	}
	state.pins++
	return state.handle
}

func (s *sharedState) unpin() {
	s.mu.Lock()
	s.pins--
	last := s.pins == 0
	s.mu.Unlock()
	if last {
		C.streaming_release_shared_v1(s.handle)
	}
}

// Close forbids new opens and releases the service after pending opens.
func (s *Shared) Close() error {
	if s == nil || s.state == nil {
		return nil
	}
	state := s.state
	state.mu.Lock()
	wasClosed := state.closed
	state.closed = true
	state.mu.Unlock()
	if !wasClosed {
		state.unpin()
	}
	return nil
}
