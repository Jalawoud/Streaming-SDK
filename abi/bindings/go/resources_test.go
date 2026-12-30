package streaming

import (
	"bytes"
	"errors"
	"runtime"
	"sync"
	"sync/atomic"
	"testing"
	"unsafe"
)

func openBridge(t *testing.T, peer Peer, services ...*Shared) *Endpoint {
	t.Helper()
	e, err := OpenShared("bridge", nil, peer, services...)
	if err != nil {
		t.Fatal(err)
	}
	t.Cleanup(func() {
		if err := e.Close(); err != nil {
			t.Error(err)
		}
	})
	return e
}

func expectCall(t *testing.T, e *Endpoint, method string, input, want []byte) {
	t.Helper()
	got, err := e.Call(method, input)
	if err != nil || !bytes.Equal(got, want) {
		t.Fatalf("%s: got %q, %v; want %q", method, got, err, want)
	}
}

func TestSharedRuntimeCapacity(t *testing.T) {
	var services []*Shared
	for i := 0; i < 66; i++ {
		root, err := Open("bridge", nil, nil)
		if err != nil {
			t.Fatal(err)
		}
		token, err := root.Share("runtime")
		if closeErr := root.Close(); closeErr != nil {
			t.Error(closeErr)
		}
		if err != nil {
			t.Fatal(err)
		}
		t.Cleanup(func() {
			if err := token.Close(); err != nil {
				t.Error(err)
			}
		})
		services = append(services, token)
	}
	if _, err := OpenShared("bridge", nil, nil, services...); !statusIs(err, Invalid) {
		t.Fatalf("over capacity: %v", err)
	}
	e := openBridge(t, nil, services[:65]...)
	expectCall(t, e, "echo", []byte("full"), []byte("full"))
}

func TestBinding(t *testing.T) {
	e := openBridge(t, nil)
	blob := []byte("blob")
	if err := e.BindBytes("blob", []byte{0, 255, 42}); err != nil {
		t.Fatal(err)
	}
	expectCall(t, e, "resource", blob, []byte("3"))
	if err := e.BindBytes("blob", nil); err != nil {
		t.Fatal(err)
	}
	expectCall(t, e, "resource", blob, []byte("0"))
	var released atomic.Int32
	bind := func(kind string) error {
		data := []byte{42, 0}
		var pin runtime.Pinner
		pin.Pin(&data[0])
		return e.UnsafeBindNative("blob", kind, unsafe.Pointer(&data[0]), uintptr(len(data)), func() {
			pin.Unpin()
			released.Add(1)
		})
	}
	if err := bind("malformed kind"); !statusIs(err, Invalid) || released.Load() != 1 {
		t.Fatalf("invalid bind: %v, releases %d", err, released.Load())
	}
	expectCall(t, e, "resource", blob, []byte("0"))
	if err := bind("bytes"); err != nil {
		t.Fatal(err)
	}
	runtime.GC()
	expectCall(t, e, "resource", blob, []byte("2"))
	if released.Load() != 1 {
		t.Fatal("early release")
	}
	if err := e.Unbind("blob"); err != nil {
		t.Fatal(err)
	}
	if released.Load() != 2 {
		t.Fatal("missing release")
	}
	if _, err := e.Call("resource", blob); err == nil {
		t.Fatal("resource still bound")
	}
	if err := bind("custom.kind"); err != nil {
		t.Fatal(err)
	}
	if _, err := e.Call("resource", blob); err == nil {
		t.Fatal("wrong kind accepted")
	}
	if err := e.Close(); err != nil {
		t.Fatal(err)
	}
	if released.Load() != 3 {
		t.Fatal("missing close release")
	}
	if err := bind("bytes"); !errors.Is(err, ErrClosed) || released.Load() != 4 {
		t.Fatalf("closed bind: %v, releases %d", err, released.Load())
	}
}

func TestCallbackScope(t *testing.T) {
	e := openBridge(t, func(method string, in []byte) ([]byte, error) {
		payload, err := ViewBytes("payload")
		if err != nil || !bytes.Equal(payload, in) {
			return nil, errors.New("wrong payload")
		}
		if err := UnsafeWithView("payload", "unknown", func(unsafe.Pointer, uintptr) error { return nil }); err == nil {
			return nil, errors.New("accepted wrong kind")
		}
		if _, err := Service("unknown", nil); err == nil {
			return nil, errors.New("unexpected grant")
		}
		if method == "borrow" {
			if _, err := Service("echo", nil); err == nil {
				return nil, errors.New("borrow allowed service")
			}
			return payload, nil
		}
		if method != "scoped" {
			return nil, errors.New("unexpected callback method")
		}
		if string(in) == "fail" {
			return nil, &Error{Invalid, "bad input"}
		}
		if string(in) == "panic" {
			panic("peer panic")
		}
		// A new goroutine cannot inherit the granting thread's callback scope.
		denied := make(chan bool)
		go func() {
			_, a := ViewBytes("payload")
			_, b := Service("echo", nil)
			denied <- a != nil && b != nil
		}()
		if !<-denied {
			return nil, errors.New("scope crossed thread")
		}
		return Service("echo", append(payload, 0, 255))
	})
	for _, method := range []string{"borrow", "scoped"} {
		for _, input := range [][]byte{nil, {0, 255, 42}} {
			want := input
			if method == "scoped" {
				want = append(bytes.Clone(input), 0, 255)
			}
			expectCall(t, e, method, input, want)
			if _, err := ViewBytes("payload"); err == nil {
				t.Fatal("expired view accessible")
			}
			if _, err := Service("echo", nil); err == nil {
				t.Fatal("expired service accessible")
			}
		}
	}
	if _, err := e.Call("scoped", []byte("fail")); !statusIs(err, Invalid) {
		t.Fatalf("expected peer error: %v", err)
	}
	if _, err := e.Call("scoped", []byte("panic")); !statusIs(err, Panic) {
		t.Fatalf("expected peer panic: %v", err)
	}
	expectCall(t, e, "scoped", []byte{42}, []byte{42, 0, 255})
}

func TestShared(t *testing.T) {
	a := openBridge(t, nil)
	if _, err := a.Share("unknown"); !statusIs(err, Unsupported) {
		t.Fatalf("unknown grant: %v", err)
	}
	service, err := a.Share("store")
	if err != nil {
		t.Fatal(err)
	}
	defer service.Close()
	if duplicate, err := OpenShared("bridge", nil, nil, service, service); err == nil {
		duplicate.Close()
		t.Fatal("duplicate service accepted")
	}
	b := openBridge(t, nil, service)
	independent := openBridge(t, nil)
	expectCall(t, a, "set", []byte{0, 255, 42}, nil)
	expectCall(t, b, "get", nil, []byte{0, 255, 42})
	expectCall(t, independent, "get", nil, nil)
	expectCall(t, b, "set", []byte{255, 0}, nil)
	expectCall(t, a, "get", nil, []byte{255, 0})
	if err := a.Close(); err != nil {
		t.Fatal(err)
	}
	c := openBridge(t, nil, service)
	if err := service.Close(); err != nil {
		t.Fatal(err)
	}
	if _, err := OpenShared("bridge", nil, nil, service); !errors.Is(err, ErrClosed) {
		t.Fatal("reused closed service")
	}
	expectCall(t, c, "get", nil, []byte{255, 0})
	expectCall(t, b, "set", []byte{1}, nil)
	expectCall(t, c, "get", nil, []byte{1})
}

func TestSharedConcurrentClose(t *testing.T) {
	a := openBridge(t, nil)
	service, err := a.Share("store")
	if err != nil {
		t.Fatal(err)
	}
	defer service.Close()
	expectCall(t, a, "set", []byte{42}, nil)
	start := make(chan struct{})
	var wg sync.WaitGroup
	for i := 0; i < 8; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			<-start
			b, err := OpenShared("bridge", nil, nil, service)
			if errors.Is(err, ErrClosed) {
				return
			}
			if err != nil {
				t.Error(err)
				return
			}
			defer b.Close()
			got, err := b.Call("get", nil)
			if err != nil || !bytes.Equal(got, []byte{42}) {
				t.Errorf("get %q: %v", got, err)
			}
		}()
	}
	close(start)
	runtime.Gosched()
	service.Close()
	wg.Wait()
}

func TestReleasePanicIsContained(t *testing.T) {
	endpoint := openBridge(t, nil)
	data := new(byte)
	pin := new(runtime.Pinner)
	pin.Pin(data)
	var count atomic.Int32
	err := endpoint.UnsafeBindNative("opaque", "test.opaque", unsafe.Pointer(data), 0, func() {
		pin.Unpin()
		count.Add(1)
		panic("native owner cleanup")
	})
	if err != nil {
		t.Fatal(err)
	}
	if err = endpoint.BindBytes("opaque", []byte{3}); err != nil {
		t.Fatal(err)
	}
	expectCall(t, endpoint, "resource", []byte("opaque"), []byte("1"))
	if count.Load() != 1 {
		t.Fatalf("release count: %d", count.Load())
	}
}

func TestDescriptorBinding(t *testing.T) {
	e := openBridge(t, nil)
	var releases atomic.Int32
	release := func() { releases.Add(1) }
	for _, kind := range []string{"dmabuf.fd", "sync.fd"} {
		if err := e.UnsafeBindFD("plane", kind, 0, release); err != nil {
			t.Fatal(err)
		}
		runtime.GC()
		if err := e.Unbind("plane"); err != nil {
			t.Fatal(err)
		}
	}
	if e.UnsafeBindFD("bad", "bytes", 3, release) == nil || e.UnsafeBindFD("bad", "sync.fd", -1, release) == nil {
		t.Fatal("invalid descriptor accepted")
	}
	if releases.Load() != 4 {
		t.Fatalf("released %d references, want 4", releases.Load())
	}
}
