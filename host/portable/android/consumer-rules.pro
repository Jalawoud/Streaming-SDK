# The native host constructs Bridge(Plugin, Services). JNI also resolves its
# native methods and private callback methods by signature.
-keep,includedescriptorclasses class org.streaming.portable.sdk.Bridge { *; }

# A Java plugin's default capabilities depend on which hooks it overrides.
-keep,includedescriptorclasses interface org.streaming.portable.sdk.Plugin { *; }
-keepclassmembers class * implements org.streaming.portable.sdk.Plugin {
    public org.streaming.portable.sdk.Reply prepare(...);
    public org.streaming.portable.sdk.Reply event(...);
    public org.streaming.portable.sdk.Reply invoke(...);
    public org.streaming.portable.sdk.Reply observe(...);
}

-keepclasseswithmembers class org.streaming.portable.sdk.AndroidMedia {
    native <methods>;
}
