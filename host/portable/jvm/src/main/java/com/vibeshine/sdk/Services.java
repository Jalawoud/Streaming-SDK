package com.vibeshine.sdk;

/** Host operations scoped to one prepare or event callback and its calling thread. */
@FunctionalInterface
public interface Services {
    Reply<byte[]> invoke(Request request);
}
