# The native host constructs Bridge(Plugin, Services). JNI also resolves its
# native methods and private callback methods by signature.
-keep,includedescriptorclasses class com.vibeshine.sdk.Bridge { *; }

# A Java plugin's default capabilities depend on which hooks it overrides.
-keep,includedescriptorclasses interface com.vibeshine.sdk.Plugin { *; }
-keepclassmembers class * implements com.vibeshine.sdk.Plugin {
    public com.vibeshine.sdk.Reply prepare(...);
    public com.vibeshine.sdk.Reply event(...);
    public com.vibeshine.sdk.Reply invoke(...);
    public com.vibeshine.sdk.Reply observe(...);
}

-keepclasseswithmembers class com.vibeshine.sdk.AndroidMedia {
    native <methods>;
}
