package streaming

import (
	"bytes"
	"errors"
	"runtime"
	"testing"
)

func statusIs(err error, code int32) bool {
	var sdk *Error
	return errors.As(err, &sdk) && sdk.Code == code
}

func TestBridge(t *testing.T) {
	var endpoint *Endpoint
	peer := func(method string, input []byte) ([]byte, error) {
		if method != "invoke" {
			return nil, errors.New("unexpected peer method")
		}
		switch string(input) {
		case "invalid":
			return nil, &Error{Invalid, "déjà vu"}
		case "fail":
			return nil, errors.New("ordinary error")
		case "panic":
			panic("private information")
		case "nested":
			if _, err := endpoint.Call("echo", nil); !statusIs(err, Busy) {
				return nil, errors.New("nested call was not busy")
			}
			if !statusIs(endpoint.Close(), Busy) {
				return nil, errors.New("nested close was not busy")
			}
			return nil, nil
		}
		return append(input, 42), nil
	}
	var err error
	endpoint, err = Open(DOMAIN_BRIDGE, nil, peer)
	if err != nil {
		t.Fatal(err)
	}
	defer endpoint.Close()
	runtime.GC()
	for _, input := range [][]byte{nil, {0, 255, 42}, bytes.Repeat([]byte{128}, 1024*1024)} {
		out, err := endpoint.Call("echo", input)
		if err != nil || !bytes.Equal(out, input) {
			t.Fatalf("echo len %d: %v", len(input), err)
		}
	}
	for _, test := range []struct {
		input   string
		code    int32
		message string
	}{
		{"invalid", Invalid, "déjà vu"}, {"fail", Failed, "ordinary error"}, {"panic", Panic, "Go peer panicked"},
	} {
		_, err := endpoint.Call("invoke", []byte(test.input))
		var sdk *Error
		if !errors.As(err, &sdk) || sdk.Code != test.code || sdk.Message != test.message {
			t.Fatalf("peer %s: %v", test.input, err)
		}
	}
	if _, err := endpoint.Call("invoke", []byte("nested")); err != nil {
		t.Fatal(err)
	}
	out, err := endpoint.Call("invoke", []byte{0, 255})
	if err != nil || !bytes.Equal(out, []byte{0, 255, 42}) {
		t.Fatalf("invoke %v: %v", out, err)
	}
	if _, err := endpoint.Call("other", nil); !statusIs(err, Unsupported) {
		t.Fatal(err)
	}
	if err := endpoint.Close(); err != nil {
		t.Fatal(err)
	}
	if err := endpoint.Close(); err != nil {
		t.Fatal(err)
	}
	if _, err := endpoint.Call("echo", nil); !errors.Is(err, ErrClosed) {
		t.Fatal(err)
	}
	if _, err := Open("missing", nil, peer); !statusIs(err, Unsupported) {
		t.Fatal(err)
	}
}

func TestConcurrentClose(t *testing.T) {
	entered, resume := make(chan struct{}), make(chan struct{})
	endpoint, err := Open("bridge", nil, func(string, []byte) ([]byte, error) {
		close(entered)
		<-resume
		return nil, nil
	})
	if err != nil {
		t.Fatal(err)
	}
	defer endpoint.Close()
	done := make(chan error)
	go func() { _, err := endpoint.Call("invoke", nil); done <- err }()
	<-entered
	err = endpoint.Close()
	close(resume)
	if !statusIs(err, Busy) {
		t.Fatal(err)
	}
	if err := <-done; err != nil {
		t.Fatal(err)
	}
	if err := endpoint.Close(); err != nil {
		t.Fatal(err)
	}
}

func TestState(t *testing.T) {
	endpoint, err := Open("state", []byte("{}"), nil)
	if err != nil {
		t.Fatal(err)
	}
	defer endpoint.Close()
	write, err := endpoint.Call("files.write", []byte(`{"area":"temporary","name":"x","data":[0,255,42]}`))
	if err != nil || string(write) != "null" {
		t.Fatalf("write %s: %v", write, err)
	}
	read, err := endpoint.Call("files.read", []byte(`{"area":"temporary","name":"x"}`))
	if err != nil || string(read) != "[0,255,42]" {
		t.Fatalf("read %s: %v", read, err)
	}
	if _, err := endpoint.Call("files.read", []byte(`{"area":"temporary","name":"../x"}`)); err == nil {
		t.Fatal("accepted traversal")
	}
}
