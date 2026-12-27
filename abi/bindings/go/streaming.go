// Package streaming provides Go access to the versioned Streaming SDK C API.
package streaming

/*
#cgo CFLAGS: -I${SRCDIR}/../../include
#cgo LDFLAGS: -lstreaming_abi
#include "bridge.h"
*/
import "C"

import (
	"errors"
	"fmt"
	"runtime"
	"runtime/cgo"
	"sync/atomic"
	"unsafe"
)

const (
	Invalid     = C.STREAMING_INVALID
	Failed      = C.STREAMING_FAILED
	Unsupported = C.STREAMING_UNSUPPORTED
	Busy        = C.STREAMING_BUSY
	Panic       = C.STREAMING_PANIC
)

// Error preserves the native status and the complete diagnostic.
type Error struct {
	Code    int32
	Message string
}

func (e *Error) Error() string {
	return fmt.Sprintf("streaming SDK status %d: %s", e.Code, e.Message)
}

// Peer receives owned inputs. Calls may be concurrent. Return an *Error to
// select a specific native status, or any other error for Failed.
type Peer func(method string, input []byte) ([]byte, error)

type callback struct {
	peer Peer
	refs atomic.Int64
}

//export goStreamingRetain
func goStreamingRetain(id C.uintptr_t) {
	cgo.Handle(id).Value().(*callback).refs.Add(1)
}

//export goStreamingRelease
func goStreamingRelease(id C.uintptr_t) {
	h := cgo.Handle(id)
	if h.Value().(*callback).refs.Add(-1) == 0 {
		h.Delete()
	}
}

func copied(span C.streaming_bytes) []byte {
	return append([]byte(nil), unsafe.Slice((*byte)(unsafe.Pointer(span.data)), int(span.len))...)
}

func bytesPtr(data []byte) *C.uint8_t {
	if len(data) == 0 {
		return nil
	}
	return (*C.uint8_t)(unsafe.Pointer(unsafe.SliceData(data)))
}

//export goStreamingReceive
func goStreamingReceive(id C.uintptr_t, data C.streaming_bytes) {
	target := cgo.Handle(id).Value().(*[]byte)
	*target = copied(data)
}

//export goStreamingInvoke
func goStreamingInvoke(id C.uintptr_t, method, input C.streaming_bytes, write C.streaming_write, writer unsafe.Pointer) C.int32_t {
	data, code := invoke(id, method, input)
	C.go_sdk_reply(write, writer, bytesPtr(data), C.size_t(len(data)))
	return code
}

func invoke(id C.uintptr_t, method, input C.streaming_bytes) (data []byte, code C.int32_t) {
	defer func() {
		if recover() != nil {
			data, code = []byte("Go peer panicked"), Panic
		}
	}()
	peer := cgo.Handle(id).Value().(*callback).peer
	result, err := peer(string(copied(method)), copied(input))
	if err == nil {
		return result, C.STREAMING_OK
	}
	var sdk *Error
	if errors.As(err, &sdk) && sdk.Code != 0 {
		return []byte(sdk.Message), C.int32_t(sdk.Code)
	}
	return []byte(err.Error()), Failed
}

type response struct {
	data []byte
	err  error
}

type request struct {
	method string
	data   []byte
	close  bool
}

type owner struct {
	busy     atomic.Bool
	closed   atomic.Bool
	requests chan request
	replies  chan response
}

// Endpoint owns one native endpoint. Always call Close after a successful Open.
// Concurrent or recursive operations fail with Busy instead of blocking.
type Endpoint struct{ worker *owner }

// Open creates an endpoint on a dedicated OS thread. An empty config is {}.
// The peer may be nil. Native references keep the peer alive as needed.
func Open(domain string, config []byte, peer Peer) (*Endpoint, error) {
	if C.streaming_abi_version() != C.STREAMING_ABI_V1 {
		return nil, &Error{Unsupported, "incompatible SDK ABI"}
	}
	w := &owner{requests: make(chan request), replies: make(chan response)}
	go w.run(domain, config, peer)
	if reply := <-w.replies; reply.err != nil {
		return nil, reply.err
	}
	return &Endpoint{w}, nil
}

func openNative(domain []byte, config []byte, peer Peer) (*C.streaming_endpoint, error) {
	var id C.uintptr_t
	if peer != nil {
		cb := &callback{peer: peer}
		cb.refs.Store(1)
		id = C.uintptr_t(cgo.NewHandle(cb))
		defer goStreamingRelease(id)
	}
	var endpoint *C.streaming_endpoint
	var diagnostic []byte
	h := cgo.NewHandle(&diagnostic)
	defer h.Delete()
	status := C.go_sdk_open(bytesPtr(domain), C.size_t(len(domain)), bytesPtr(config), C.size_t(len(config)), id, &endpoint, C.uintptr_t(h))
	if status != C.STREAMING_OK {
		return nil, &Error{int32(status), string(diagnostic)}
	}
	return endpoint, nil
}

func callNative(endpoint *C.streaming_endpoint, method []byte, data []byte) response {
	var output []byte
	h := cgo.NewHandle(&output)
	defer h.Delete()
	status := C.go_sdk_call(endpoint, bytesPtr(method), C.size_t(len(method)), bytesPtr(data), C.size_t(len(data)), C.uintptr_t(h))
	if status != C.STREAMING_OK {
		return response{err: &Error{int32(status), string(output)}}
	}
	return response{data: output}
}

func (w *owner) run(domain string, config []byte, peer Peer) {
	runtime.LockOSThread()
	defer runtime.UnlockOSThread()
	endpoint, err := openNative([]byte(domain), config, peer)
	w.replies <- response{err: err}
	if err != nil {
		return
	}
	for {
		req := <-w.requests
		if req.close {
			status := C.streaming_close_v1(endpoint)
			if status == Busy {
				w.replies <- response{err: &Error{Busy, "endpoint busy"}}
				continue
			}
			w.closed.Store(true)
			if status == C.STREAMING_OK {
				w.replies <- response{}
			} else {
				w.replies <- response{err: &Error{int32(status), "close failed"}}
			}
			return
		}
		w.replies <- callNative(endpoint, []byte(req.method), req.data)
	}
}

var ErrClosed = errors.New("streaming SDK endpoint closed")

func (e *Endpoint) send(req request) ([]byte, error) {
	if e == nil || e.worker == nil {
		return nil, ErrClosed
	}
	w := e.worker
	if !w.busy.CompareAndSwap(false, true) {
		return nil, &Error{Busy, "endpoint busy"}
	}
	defer w.busy.Store(false)
	if w.closed.Load() {
		return nil, ErrClosed
	}
	w.requests <- req
	reply := <-w.replies
	return reply.data, reply.err
}

// Call invokes any domain method. Input is borrowed until return. The caller
// owns the returned bytes.
func (e *Endpoint) Call(method string, input []byte) ([]byte, error) {
	return e.send(request{method: method, data: input})
}

// Close releases the endpoint and its owner thread. Retry after Busy.
func (e *Endpoint) Close() error {
	_, err := e.send(request{close: true})
	if err == ErrClosed {
		return nil
	}
	return err
}
