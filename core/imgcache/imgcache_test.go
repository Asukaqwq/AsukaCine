package imgcache

import (
	"bytes"
	"os"
	"strings"
	"sync"
	"testing"

	"linplayer/core/paths"
)

func TestPutConcurrentSameKeyAtomic(t *testing.T) {
	paths.SetRoot(t.TempDir())
	Clear()

	payload := bytes.Repeat([]byte{0x89, 0x50, 0x4E, 0x47, 0x0D, 0x0A, 0x1A, 0x0A}, 1024)
	const key = "lp-actor:v1:concurrent-test"

	var wg sync.WaitGroup
	for i := 0; i < 16; i++ {
		wg.Add(1)
		go func() {
			defer wg.Done()
			Put(key, payload)
		}()
	}
	wg.Wait()

	got := Get(key)
	if !bytes.Equal(got, payload) {
		t.Fatalf("concurrent Put corrupted disk cache: got %d bytes, want %d", len(got), len(payload))
	}
	ents, err := os.ReadDir(Dir())
	if err != nil {
		t.Fatal(err)
	}
	for _, e := range ents {
		if strings.Contains(e.Name(), ".tmp") {
			t.Fatalf("unexpected leftover temp file: %s", e.Name())
		}
	}
}
