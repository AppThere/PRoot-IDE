// The Compose Multiplatform Shell (section 5). A separate build from the
// legacy Android app at the repository root, so desktop Shells build without
// the Android toolchain. Pass -PwithAndroid=true to add the Android target
// (needs Google's Maven repository and the Android SDK; see docs/adr/0005).
pluginManagement {
    repositories {
        gradlePluginPortal()
        mavenCentral()
        if (providers.gradleProperty("withAndroid").orNull == "true") google()
    }
}

dependencyResolutionManagement {
    repositories {
        mavenCentral()
        if (providers.gradleProperty("withAndroid").orNull == "true") google()
    }
}

rootProject.name = "proot-ide-shell"

include(":shell-protocol", ":shell-a2ui", ":shell-editor", ":shell-ui", ":shell-desktop")
