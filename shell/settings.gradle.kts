// The Compose Multiplatform Shell (section 5). A separate build from the
// legacy Android app at the repository root, so desktop Shells build without
// the Android SDK (see docs/adr/0005).
pluginManagement {
    repositories {
        gradlePluginPortal()
        mavenCentral()
        google()
    }
}

dependencyResolutionManagement {
    repositories {
        mavenCentral()
        // Compose Multiplatform depends on androidx libraries published here.
        google()
    }
}

rootProject.name = "proot-ide-shell"

include(":shell-protocol", ":shell-a2ui", ":shell-editor", ":shell-ui", ":shell-desktop")
