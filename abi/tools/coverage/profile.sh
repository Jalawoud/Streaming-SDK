# Sourced by the Linux conformance scripts. A single JVM or Apple build
# exercises two languages, each with an independent profile destination.
case "$1" in
    C++) profile_language=cpp ;;
    C#) profile_language=csharp ;;
    Objective-C) profile_language=objc ;;
    c|cpp|rust|java|kotlin|python|go|csharp|swift|objc|mixed|C|Rust|Java|Kotlin|Python|Go|Swift)
        profile_language=${1,,} ;;
    *) echo "Unknown coverage language $1" >&2; exit 2 ;;
esac
[[ "$STREAMING_PROFILE_DIR" = /* ]] || { echo "Use an absolute STREAMING_PROFILE_DIR" >&2; exit 2; }
mkdir -p "$STREAMING_PROFILE_DIR/$profile_language/$2"
export LLVM_PROFILE_FILE="$STREAMING_PROFILE_DIR/$profile_language/$2/%p-%m.profraw"
unset profile_language
