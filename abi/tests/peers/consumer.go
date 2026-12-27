package main

import (
	"fmt"
	"os"
	"sync/atomic"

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

func record(method string, data []byte) {
	_, err := fmt.Printf("%s %d\n", method, len(data))
	check(err)
	_, err = os.Stdout.Write(data)
	check(err)
}

func main() {
	var sequence atomic.Uint32
	peer := func(method string, data []byte) ([]byte, error) {
		record(method, data)
		reply := read(fmt.Sprintf("reply%d", sequence.Add(1)-1))
		if method == "hooks.enter.wrap" {
			result, err := sdk.Service("hooks.next", data)
			check(err)
			record("hooks.next", result)
		}
		return reply, nil
	}
	endpoint, err := sdk.Open(os.Args[1], read("config"), peer)
	check(err)
	defer func() { check(endpoint.Close()) }()
	for i, method := range os.Args[2:] {
		result, err := endpoint.Call(method, read(fmt.Sprintf("request%d", i)))
		check(err)
		record(method, result)
	}
}
