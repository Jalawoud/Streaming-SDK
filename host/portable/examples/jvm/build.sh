#!/usr/bin/env bash
# Run with an absolute output directory. The example pins this directory.
set -euo pipefail
cd "$(dirname "$0")"
[[ $# = 1 && $1 = /* ]] || { echo "Usage: $0 /absolute/output" >&2; exit 2; }
out=$(realpath -m "$1")
javac=$(realpath "$(command -v javac)")
jdk=$(realpath "${JAVA_HOME:-${javac%/bin/javac}}")
kotlinc=$(command -v "${KOTLINC_EXECUTABLE:-kotlinc}")
# Java's class path and the Linux dynamic loader interpret separators in paths.
if [[ "$out$jdk" =~ [^[:alnum:]_./\ -] ]]; then
    echo "Choose plain output and JDK paths without special characters" >&2
    exit 2
fi

sdk="$out/sdk"
jni="$sdk/jvm"
cmake -S ../.. -B "$sdk" -DCMAKE_BUILD_TYPE=Release -DSTREAMING_PORTABLE_TESTS=ON \
    -DSTREAMING_PORTABLE_INSTALL=OFF -DSTREAMING_BUILD_JVM=ON -DKOTLINC_EXECUTABLE="$kotlinc"
cmake --build "$sdk" --parallel 4 --target streaming_portable_jni streaming_kotlin \
    streaming_c_conformance streaming_cpp_conformance

classes="$out/classes"
cp="$jni/streaming-host-sdk.jar:$jni/streaming-host-sdk-kt.jar"
"$jdk/bin/javac" --release 8 -Xlint:all,-options -Werror -cp "$cp" -d "$classes" JavaController.java
"$kotlinc" -jvm-target 1.8 -Werror -cp "$cp" -include-runtime -d "$out/kotlin.jar" KotlinController.kt

flags=(-std=c11 -Wall -Wextra -Werror -pedantic -shared -fPIC -fvisibility=hidden
       -Wl,-z,defs -Wl,--disable-new-dtags -I../../include)
if [[ ${CHECK_JNI:-0} == 1 ]]; then flags+=(-DCHECK_JNI); fi
cc "${flags[@]}" vm.c -I../../jvm/include -I"$jdk/include" -I"$jdk/include/linux" \
    "-DCONTROLLER_CLASSPATH=\"$cp:$classes:$out/kotlin.jar\"" "-DCONTROLLER_JNI=\"$jni\"" \
    -Wl,-rpath,"$jdk/lib/server:$jni" -L"$jdk/lib/server" -ljvm -L"$jni" -lstreaming_portable_jni \
    -pthread -o "$out/libcontroller_vm.so"

for lang in Java Kotlin; do
    plugin="$out/lib${lang}Controller.so"
    cc "${flags[@]}" entry.c "-DCONTROLLER_CLASS=\"example/${lang}Controller\"" \
       -Wl,-rpath,"$out" -L"$out" -lcontroller_vm -o "$plugin"
    "$sdk/streaming_c_conformance" "$plugin"
    "$sdk/streaming_cpp_conformance" "$plugin"
    sha256sum "$plugin"
done
