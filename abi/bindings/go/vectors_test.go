package streaming

import (
	"bytes"
	"encoding/hex"
	"fmt"
	"os"
	"testing"
)

func TestVectors(t *testing.T) {
	path := os.Getenv("STREAMING_VECTORS")
	if path == "" {
		t.Skip("STREAMING_VECTORS unset")
	}
	data, err := os.ReadFile(path)
	if err != nil {
		t.Fatal(err)
	}
	rows := 0
	for i, line := range bytes.Split(data, []byte("\n")) {
		line = bytes.TrimSuffix(line, []byte("\r"))
		if len(line) == 0 {
			continue
		}
		fields := bytes.Split(line, []byte("\t"))
		if len(fields) != 5 {
			t.Fatalf("line %d: expected five TSV fields", i+1)
		}
		for _, field := range fields {
			if len(field) == 0 || bytes.IndexFunc(field, func(r rune) bool { return r > 127 }) >= 0 {
				t.Fatalf("line %d: expected nonempty ASCII fields", i+1)
			}
		}
		for _, column := range []int{3, 4} {
			switch {
			case string(fields[column]) == "@empty":
				fields[column] = nil
			case bytes.HasPrefix(fields[column], []byte("@hex:")):
				raw, err := hex.DecodeString(string(fields[column][5:]))
				if err != nil {
					t.Fatalf("line %d: %v", i+1, err)
				}
				fields[column] = raw
			}
		}
		rows++
		t.Run(fmt.Sprintf("%d/%s/%s", i+1, fields[0], fields[2]), func(t *testing.T) {
			endpoint, err := Open(string(fields[0]), fields[1], nil)
			if err != nil {
				t.Fatal(err)
			}
			defer func() {
				if err := endpoint.Close(); err != nil {
					t.Error(err)
				}
			}()
			got, err := endpoint.Call(string(fields[2]), fields[3])
			if err != nil {
				t.Fatal(err)
			}
			if !bytes.Equal(got, fields[4]) {
				t.Fatalf("received %q, expected %q", got, fields[4])
			}
		})
	}
	if rows == 0 {
		t.Fatal("empty vector suite")
	}
}
