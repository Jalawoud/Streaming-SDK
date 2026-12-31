package main

// #cgo linux,!android LDFLAGS: -lpeer_fixture
// #include "fixture/slots.h"
// #include <stdint.h>
// #ifndef _WIN32
// #include <fcntl.h>
// static int descriptor_open(int fd) { return fcntl(fd, F_GETFD) >= 0; }
// #else
// static int descriptor_open(int fd) { (void)fd; return 0; }
// #endif
// static int slot_fd(const PeerSlot *slot) { return (int)((uintptr_t)slot->address - 1); }
import "C"

import (
	"fmt"
	"io"
	"os"
	"runtime"
	"strings"
	"sync"
	"sync/atomic"
	"time"

	sdk "github.com/Nonary/Streaming-SDK/abi/bindings/go"
)

func check(err error) {
	if err != nil {
		panic(err)
	}
}

func read(name string) []byte {
	data, err := os.ReadFile(name)
	check(err)
	return data
}

var writer sync.Mutex

func record(method string, data []byte) {
	writer.Lock()
	defer writer.Unlock()
	_, err := fmt.Printf("%s %d\n", method, len(data))
	check(err)
	_, err = os.Stdout.Write(data)
	check(err)
}

// The client owns the process main thread, including when running headless.
func init() { runtime.LockOSThread() }

func main() {
	var sequence atomic.Uint32
	peer := func(method string, data []byte) ([]byte, error) {
		record(method, data)
		reply := read(fmt.Sprintf("reply%d", sequence.Add(1)-1))
		if method == "session.native" {
			// This fixture lends both descriptors only for the callback.
			verify := func(fd int) error {
				runtime.GC()
				if C.descriptor_open(C.int(fd)) == 0 {
					return fmt.Errorf("closed session descriptor %d", fd)
				}
				return nil
			}
			check(sdk.UnsafeWithFD("plane0", "dmabuf.fd", verify))
			check(sdk.UnsafeWithFD("fence0", "sync.fd", verify))
		} else if method == "hooks.enter.wrap" {
			result, err := sdk.Service("hooks.next", data)
			check(err)
			record("hooks.next", result)
		} else if method == "portable.prepare" {
			if query := read("portable-service"); len(query) != 0 {
				result, err := sdk.Service("portable.invoke", query)
				check(err)
				record("portable.invoke", result)
			}
		}
		return reply, nil
	}
	if os.Getenv("STREAMING_TEST_NO_PEER") != "" {
		peer = nil
	}
	if os.Args[1] == sdk.DOMAIN_CLIENT {
		check(sdk.WithCurrentThread(os.Args[1], read("config"), peer, run))
		return
	}
	endpoint, err := sdk.Open(os.Args[1], read("config"), peer)
	check(err)
	defer func() { check(endpoint.Close()) }()
	check(run(endpoint))
}

func run(endpoint *sdk.Endpoint) error {
	for i := C.size_t(0); ; i++ {
		slot := C.peer_slot(i)
		if slot == nil {
			break
		}
		name, kind := C.GoString(slot.name), C.GoString(slot.kind)
		if kind == "dmabuf.fd" || kind == "sync.fd" {
			check(endpoint.UnsafeBindFD(name, kind, int(C.slot_fd(slot)), func() {}))
			continue
		}
		check(endpoint.UnsafeBindNative(name, kind,
			slot.address, uintptr(slot.length), func() {}))
	}
	control := os.Getenv("STREAMING_TEST_CONTROL_METHOD")
	ticket := []byte(`{"cancellation":true}`)
	interactive := os.Getenv("STREAMING_TEST_INTERACTIVE") != ""
	for i := 0; interactive || i < len(os.Args)-2; i++ {
		if interactive {
			record("@ready", nil)
			var index [1]byte
			_, err := os.Stdin.Read(index[:])
			if err == io.EOF {
				break
			}
			check(err)
			i = int(index[0])
		}
		method := os.Args[2+i]
		data := read(fmt.Sprintf("request%d", i))
		target := endpoint
		if method == control {
			var err error
			target, err = sdk.Open(os.Args[1], ticket, nil)
			check(err)
		}
		var result []byte
		var err error
		if name, share := strings.CutPrefix(method, "@share."); share {
			var service *sdk.Shared
			service, err = target.Share(name)
			if err == nil {
				check(service.Close())
			}
		} else {
			result, err = target.Call(method, data)
		}
		if target != endpoint {
			check(target.Close())
		}
		if method == "prepare_launch" && err == nil {
			ticket = result
		}
		for err == nil && len(result) == 0 && method == os.Getenv("STREAMING_TEST_WAIT_METHOD") {
			time.Sleep(time.Millisecond)
			result, err = endpoint.Call(method, data)
		}
		if failure, ok := err.(*sdk.Error); ok {
			record(method, []byte(failure.Message))
			record("!error", []byte(fmt.Sprint(failure.Code)))
		} else {
			check(err)
			record(method, result)
		}
	}
	return nil
}
