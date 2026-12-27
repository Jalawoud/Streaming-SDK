package streaming

import (
	"bytes"
	"errors"
	"runtime"
	"sync/atomic"
	"testing"
	"unsafe"
)

func TestCurrentThread(t *testing.T) {
	// Simulate an application with an already thread-bound renderer.
	runtime.LockOSThread()
	defer runtime.UnlockOSThread()
	caller := currentThread()
	src := openBridge(t, func(string, []byte) ([]byte, error) {
		if currentThread() == caller {
			return nil, errors.New("worker used caller thread")
		}
		return nil, nil
	})
	expectCall(t, src, "invoke", nil, nil)
	store, err := src.Share("store")
	if err != nil {
		t.Fatal(err)
	}
	defer store.Close()
	expectCall(t, src, "set", []byte{42}, nil)

	var scoped *Endpoint
	peer := func(method string, input []byte) ([]byte, error) {
		if currentThread() != caller {
			return nil, errors.New("callback left caller thread")
		}
		if method == "invoke" {
			panic("peer panic")
		}
		if _, err := scoped.Call("get", nil); !statusIs(err, Busy) || !statusIs(scoped.Close(), Busy) {
			return nil, errors.New("recursive operation accepted")
		}
		payload, err := ViewBytes("payload")
		if err != nil || !bytes.Equal(payload, input) {
			return nil, errors.New("bad callback view")
		}
		return Service("echo", payload)
	}
	err = WithCurrentThread("bridge", nil, peer, func(e *Endpoint) error {
		scoped = e
		runtime.Gosched()
		if currentThread() != caller {
			t.Fatal("consumer left caller thread")
		}
		store.Close()
		expectCall(t, e, "get", nil, []byte{42})
		expectCall(t, e, "set", []byte{0, 255}, nil)
		if _, err := e.Call("invoke", nil); !statusIs(err, Panic) {
			t.Fatalf("peer panic status: %v", err)
		}
		expectCall(t, e, "scoped", []byte{0, 255}, []byte{0, 255})

		// Every endpoint operation, including Close, must reject a
		// concurrent goroutine even while the endpoint is idle.
		done := make(chan bool)
		go func() {
			_, call := e.Call("set", []byte{1})
			_, share := e.Share("store")
			bind := e.BindBytes("name", nil)
			closeErr := e.Close()
			done <- currentThread() != caller && statusIs(call, Invalid) &&
				statusIs(share, Invalid) && statusIs(bind, Invalid) && statusIs(closeErr, Invalid)
		}()
		if !<-done {
			t.Fatal("foreign operation accepted")
		}
		// Exercise the native close result directly, bypassing send's thread
		// check. INVALID must leave the idle endpoint usable on its owner.
		rejected := make(chan error)
		go func() { rejected <- e.worker.handle(nil).err }()
		if err := <-rejected; !statusIs(err, Invalid) {
			t.Fatalf("foreign native close: %v", err)
		}
		expectCall(t, e, "get", nil, []byte{0, 255})
		return nil
	}, store)
	if err != nil {
		t.Fatal(err)
	}
	if _, err := scoped.Call("get", nil); !errors.Is(err, ErrClosed) {
		t.Fatalf("post-scope call: %v", err)
	}
	if currentThread() != caller {
		t.Fatal("caller thread lock lost")
	}
	expectCall(t, src, "get", nil, []byte{0, 255})
}

func TestCurrentThreadCleanup(t *testing.T) {
	runtime.LockOSThread()
	defer runtime.UnlockOSThread()
	caller := currentThread()
	var released atomic.Uintptr
	var scoped *Endpoint
	cause := errors.New("consumer panic")
	func() {
		defer func() {
			if recover() != cause {
				t.Error("consumer panic not preserved")
			}
		}()
		err := WithCurrentThread("bridge", nil, nil, func(e *Endpoint) error {
			scoped = e
			data := new(byte)
			pin := new(runtime.Pinner)
			pin.Pin(data)
			err := e.UnsafeBindNative("payload", "bytes", unsafe.Pointer(data), 1, func() {
				pin.Unpin()
				released.Store(currentThread())
			})
			if err != nil {
				return err
			}
			panic(cause)
		})
		t.Errorf("expected panic, got %v", err)
	}()
	if released.Load() != caller {
		t.Fatal("resource not released on calling thread")
	}
	if _, err := scoped.Call("get", nil); !errors.Is(err, ErrClosed) {
		t.Fatalf("endpoint survived panic: %v", err)
	}
}

func TestCurrentThreadErrors(t *testing.T) {
	if err := WithCurrentThread("bridge", nil, nil, nil); !statusIs(err, Invalid) {
		t.Fatalf("nil consumer: %v", err)
	}
	never := func(*Endpoint) error {
		t.Error("called consumer after failed open")
		return nil
	}
	if err := WithCurrentThread("unknown", nil, nil, never); !statusIs(err, Unsupported) {
		t.Fatalf("unknown domain: %v", err)
	}
	if err := WithCurrentThread("bridge", nil, nil, never, nil); !errors.Is(err, ErrClosed) {
		t.Fatalf("nil capability: %v", err)
	}
	cause := errors.New("application error")
	err := WithCurrentThread("bridge", nil, nil, func(e *Endpoint) error {
		if err := e.Close(); err != nil {
			return err
		}
		if _, err := e.Call("get", nil); !errors.Is(err, ErrClosed) {
			t.Errorf("call after explicit close: %v", err)
		}
		return cause
	})
	if err != cause {
		t.Fatalf("lost consumer error: %v", err)
	}
}
