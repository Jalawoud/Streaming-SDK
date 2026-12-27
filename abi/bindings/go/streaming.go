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

// PeerRegistration optionally reports the last native use of a peer. Each
// retained registration calls Release once, even if Open then fails. It can
// run before Open returns or on another thread after Close. A failure before
// native retention does not call Release. Both functions must be thread-safe.
type PeerRegistration struct {
	Invoke  Peer
	Release func()
}

type callback struct {
	peer     PeerRegistration
	resource func()
	refs     atomic.Int64
}

//export goStreamingRetain
func goStreamingRetain(id C.uintptr_t) {
	cgo.Handle(id).Value().(*callback).refs.Add(1)
}

//export goStreamingRelease
func goStreamingRelease(id C.uintptr_t) {
	h := cgo.Handle(id)
	cb := h.Value().(*callback)
	// Only the C release callback signals the end of a peer registration.
	if cb.peer.Release != nil {
		runCleanup(cb.peer.Release)
	}
	cb.drop(h)
}

func (cb *callback) drop(h cgo.Handle) {
	if cb.refs.Add(-1) == 0 {
		h.Delete()
		// UnsafeBindNative consumes the caller's resource even on failure.
		if cb.resource != nil {
			runCleanup(cb.resource)
		}
	}
}

func runCleanup(release func()) {
	defer func() { _ = recover() }()
	release()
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
	peer := cgo.Handle(id).Value().(*callback).peer.Invoke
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

// A nil request closes the endpoint.
type request func(*C.streaming_endpoint) response

type owner struct {
	busy     atomic.Bool
	closed   atomic.Bool
	native   *C.streaming_endpoint
	thread   uintptr // Nonzero only for a scoped caller-thread endpoint.
	requests chan request
	replies  chan response
}

// Endpoint owns one native endpoint. Always call Close after Open or OpenShared.
// WithCurrentThread manages closing automatically. Recursive calls fail with Busy.
type Endpoint struct{ worker *owner }

// Open creates an endpoint on a dedicated OS thread. An empty config is {}.
// The peer may be nil. Native references keep the peer alive as needed.
func Open(domain string, config []byte, peer Peer) (*Endpoint, error) {
	return OpenShared(domain, config, peer)
}

// ABIVersion returns the linked runtime's public ABI version.
func ABIVersion() uint32 { return uint32(C.streaming_abi_version()) }

// OpenShared opens a new endpoint with only the specified capabilities.
// The caller retains ownership of each Shared and can close it after OpenShared.
func OpenShared(domain string, config []byte, peer Peer, services ...*Shared) (*Endpoint, error) {
	return PeerRegistration{Invoke: peer}.Open(domain, config, services...)
}

// Open uses the same dedicated thread and optional services as OpenShared.
func (peer PeerRegistration) Open(domain string, config []byte, services ...*Shared) (*Endpoint, error) {
	return openEndpoint(domain, config, peer, services, false)
}

func currentThread() uintptr { return uintptr(C.go_sdk_thread()) }

// WithCurrentThread opens, uses and closes an endpoint on the caller's current
// OS thread. Use this for a main loop or an existing thread-bound graphics
// context. Select the correct thread before calling. All endpoint operations
// must run in use on the calling goroutine. Services follow OpenShared rules.
// On panic the endpoint is closed before the panic continues.
func WithCurrentThread(domain string, config []byte, peer Peer, use func(*Endpoint) error, services ...*Shared) error {
	return PeerRegistration{Invoke: peer}.WithCurrentThread(domain, config, use, services...)
}

// WithCurrentThread scopes this registration's endpoint to the caller's OS thread.
func (peer PeerRegistration) WithCurrentThread(domain string, config []byte, use func(*Endpoint) error, services ...*Shared) (err error) {
	if use == nil {
		return &Error{Invalid, "missing endpoint consumer"}
	}
	runtime.LockOSThread()
	defer runtime.UnlockOSThread()
	endpoint, err := openEndpoint(domain, config, peer, services, true)
	if err != nil {
		return err
	}
	defer func() {
		if closeErr := endpoint.Close(); closeErr != nil {
			if err == nil {
				err = closeErr
			} else {
				err = errors.Join(err, closeErr)
			}
		}
	}()
	return use(endpoint)
}

func openEndpoint(domain string, config []byte, peer PeerRegistration, services []*Shared, current bool) (*Endpoint, error) {
	if peer.Release != nil && peer.Invoke == nil {
		return nil, &Error{Invalid, "missing peer callback"}
	}
	if ABIVersion() != C.STREAMING_ABI_V1 {
		return nil, &Error{Unsupported, "incompatible SDK ABI"}
	}
	if len(services) > 65 {
		return nil, &Error{Invalid, "too many shared services"}
	}
	refs := make([]*C.streaming_shared, 0, len(services))
	for _, service := range services {
		ref := service.pin()
		if ref == nil {
			return nil, ErrClosed
		}
		defer service.state.unpin()
		refs = append(refs, ref)
	}
	if current {
		native, err := openNative([]byte(domain), config, peer, refs)
		if err != nil {
			return nil, err
		}
		return &Endpoint{&owner{native: native, thread: currentThread()}}, nil
	}
	w := &owner{requests: make(chan request), replies: make(chan response)}
	go w.run(domain, config, peer, refs)
	if reply := <-w.replies; reply.err != nil {
		return nil, reply.err
	}
	return &Endpoint{w}, nil
}

func openNative(domain []byte, config []byte, peer PeerRegistration, services []*C.streaming_shared) (*C.streaming_endpoint, error) {
	var id C.uintptr_t
	if peer.Invoke != nil {
		cb := &callback{peer: peer}
		cb.refs.Store(1)
		id = C.uintptr_t(cgo.NewHandle(cb))
		defer cb.drop(cgo.Handle(id))
	}
	var endpoint *C.streaming_endpoint
	var diagnostic []byte
	h := cgo.NewHandle(&diagnostic)
	defer h.Delete()
	status := C.go_sdk_open(bytesPtr(domain), C.size_t(len(domain)), bytesPtr(config), C.size_t(len(config)), id, unsafe.SliceData(services), C.size_t(len(services)), &endpoint, C.uintptr_t(h))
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

func (w *owner) run(domain string, config []byte, peer PeerRegistration, services []*C.streaming_shared) {
	runtime.LockOSThread()
	defer runtime.UnlockOSThread()
	var err error
	w.native, err = openNative([]byte(domain), config, peer, services)
	w.replies <- response{err: err}
	if err != nil {
		return
	}
	for !w.closed.Load() {
		w.replies <- w.handle(<-w.requests)
	}
}

// Both paths dispatch only on the OS thread that called openNative.
func (w *owner) handle(req request) response {
	if req != nil {
		return req(w.native)
	}
	status := C.streaming_close_v1(w.native)
	if status == Busy {
		return response{err: &Error{Busy, "endpoint busy"}}
	}
	if status == C.STREAMING_OK || status == Panic {
		w.native = nil
		w.closed.Store(true)
	}
	if status != C.STREAMING_OK {
		return response{err: &Error{int32(status), "close failed"}}
	}
	return response{}
}

var ErrClosed = errors.New("streaming SDK endpoint closed")

func (e *Endpoint) send(req request) ([]byte, error) {
	if e == nil || e.worker == nil {
		return nil, ErrClosed
	}
	w := e.worker
	// Reject foreign calls before taking the busy flag. They must never
	// prevent deferred cleanup on the opening thread.
	if w.thread != 0 && !w.closed.Load() && currentThread() != w.thread {
		return nil, &Error{Invalid, "use the endpoint on its opening thread"}
	}
	if !w.busy.CompareAndSwap(false, true) {
		return nil, &Error{Busy, "endpoint busy"}
	}
	defer w.busy.Store(false)
	if w.closed.Load() {
		return nil, ErrClosed
	}
	if w.thread != 0 {
		reply := w.handle(req)
		return reply.data, reply.err
	}
	w.requests <- req
	reply := <-w.replies
	return reply.data, reply.err
}

// Call invokes any domain method. Input is borrowed until return. The caller
// owns the returned bytes.
func (e *Endpoint) Call(method string, input []byte) ([]byte, error) {
	return e.send(func(endpoint *C.streaming_endpoint) response { return callNative(endpoint, []byte(method), input) })
}

// Close releases the endpoint and any dedicated owner thread. Retry after Busy.
func (e *Endpoint) Close() error {
	_, err := e.send(nil)
	if err == ErrClosed {
		return nil
	}
	return err
}
