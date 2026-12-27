package streaming

import "testing"

func TestNestedOuterContinuation(t *testing.T) {
	var submits int
	var expired func() int32
	result := Present(func(outer func() int32) int32 {
		accepted := Present(func(inner func() int32) int32 {
			expired = inner
			return outer()
		}, func() int32 {
			t.Error("wrong downstream")
			return PresentFailed
		})
		if outer() != PresentUsed || expired() != PresentInvalid {
			t.Error("continuation lifetime mismatch")
		}
		return accepted
	}, func() int32 { submits++; return PresentAccepted })
	if result != PresentAccepted || submits != 1 {
		t.Fatalf("nested outer result %d, submits %d", result, submits)
	}
}

func TestPresent(t *testing.T) {
	var expired func() int32
	var submits int
	submit := func() int32 { submits++; return PresentAccepted }
	result := Present(func(next func() int32) int32 {
		expired = next
		ch := make(chan int32)
		go func() { ch <- next() }()
		if status := <-ch; status != PresentInvalid {
			t.Errorf("other thread status %d", status)
		}
		if first := next(); first != PresentAccepted {
			t.Errorf("first result %d", first)
		}
		return next()
	}, submit)
	if result != PresentUsed || submits != 1 {
		t.Fatalf("result %d, submits %d", result, submits)
	}
	if expired() != PresentInvalid {
		t.Fatal("expired continuation still usable")
	}
	if Present(func(func() int32) int32 { return PresentSkipped }, submit) != PresentSkipped || submits != 1 {
		t.Fatal("skip submitted a frame")
	}
	forward := func(next func() int32) int32 { return next() }
	if Present(forward, func() int32 { return -77 }) != -77 {
		t.Fatal("lost downstream failure")
	}
	if Present(forward, func() int32 { return 42 }) != PresentInvalid {
		t.Fatal("invalid status accepted")
	}
	if Present(forward, func() int32 { panic("submit") }) != PresentPanic {
		t.Fatal("downstream panic")
	}
	if Present(func(func() int32) int32 { panic("hook") }, submit) != PresentPanic {
		t.Fatal("hook panic")
	}
	if Present(func(next func() int32) int32 {
		if expired() != PresentInvalid {
			t.Error("old continuation consumed new slot")
		}
		if Present(forward, submit) != PresentAccepted {
			t.Error("nested submission failed")
		}
		return next()
	}, submit) != PresentAccepted || submits != 3 {
		t.Fatal("missing nested or outer submission")
	}
}
