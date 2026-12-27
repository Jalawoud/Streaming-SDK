// Run only via run.sh. All image views come from the CPU fixture.
package main

// #include <stdlib.h>
import "C"
import (
	"os"
	"sync/atomic"
	"unsafe"

	sdk "github.com/Nonary/Streaming-SDK/abi/bindings/go"
)

func must(err error) {
	if err != nil {
		panic(err)
	}
}

func check(ok bool) {
	if !ok {
		panic("unexpected HDR response")
	}
}

func main() {
	var released atomic.Int32
	device, frame := C.malloc(1), C.malloc(1)
	endpoint, err := sdk.Open("hdr", nil, func(name string, _ []byte) ([]byte, error) {
		switch name {
		case "hdr.authorize":
			must(sdk.UnsafeWithView("context", "cuda.context", func(addr unsafe.Pointer, n uintptr) error {
				check(addr == device && n == 0)
				return nil
			}))
		case "hdr.produce":
			must(sdk.UnsafeWithView("image", "cuda.rgba8", func(addr unsafe.Pointer, n uintptr) error {
				check(n == 1144)
				*(*byte)(addr) = 0x34
				return nil
			}))
		case "hdr.release":
			must(sdk.UnsafeWithView("image", "cuda.rgb10a2", func(addr unsafe.Pointer, n uintptr) error {
				check(n == 1144)
				_, err := os.Stdout.Write([]byte{*(*byte)(addr)})
				return err
			}))
		default:
			panic(name)
		}
		return []byte("true"), nil
	})
	must(err)
	must(endpoint.UnsafeBindNative("gpu", "cuda.context", device, 0, func() { C.free(device); released.Add(1) }))
	must(endpoint.UnsafeBindNative("work", "cuda.frame", frame, 0, func() { C.free(frame); released.Add(1) }))
	call := func(method, file string) string {
		var packet []byte
		if file != "" {
			input, err := os.ReadFile(file)
			must(err)
			packet = input
		}
		result, err := endpoint.Call(method, packet)
		must(err)
		return string(result)
	}
	check(call("open_in_current_context", "private.json") == "{\"Ok\":{\"packed\":false,\"staging\":null}}")
	check(call("enqueue_with_release", "frame.json") == "{\"Ok\":{\"pending\":true}}")
	must(endpoint.Unbind("gpu"))
	must(endpoint.Unbind("work"))
	check(released.Load() == 0)
	check(call("is_idle", "") == "true" && released.Load() == 1)
	must(endpoint.Close())
	check(released.Load() == 2)
}
