package main

import (
	"os"
	"runtime"
	"sync/atomic"
	"unsafe"

	sdk "github.com/Nonary/Streaming-SDK/abi/bindings/go"
)

func check(err error) {
	if err != nil {
		panic(err)
	}
}

func request(name string) []byte {
	data, err := os.ReadFile(name)
	check(err)
	return data
}

func main() {
	endpoint, err := sdk.Open("portable", request("config"), nil)
	check(err)
	defer func() { check(endpoint.Close()) }()
	path := []byte(os.Args[1])
	owner := new(runtime.Pinner)
	owner.Pin(&path[0])
	var released atomic.Bool
	check(endpoint.UnsafeBindNative("module", "portable.library", unsafe.Pointer(&path[0]),
		uintptr(len(path)), func() { owner.Unpin(); released.Store(true) }))
	for _, method := range os.Args[2:] {
		reply, err := endpoint.Call(method, request(method))
		check(err)
		_, err = os.Stdout.Write(reply)
		check(err)
		if method == "load" {
			check(endpoint.Unbind("module"))
			if released.Load() {
				panic("lost module while in use")
			}
		}
	}
	if !released.Load() {
		panic("module still pinned after plugin close")
	}
}
