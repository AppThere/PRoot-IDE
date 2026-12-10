plugins {
    kotlin("multiplatform")
    kotlin("plugin.serialization")
}

kotlin {
    explicitApi()
    jvmToolchain(21)
    jvm("desktop")
    sourceSets {
        commonMain.dependencies {
            api("org.jetbrains.kotlinx:kotlinx-serialization-json:1.13.0")
            api("org.jetbrains.kotlinx:kotlinx-coroutines-core:1.11.0")
        }
        commonTest.dependencies {
            implementation(kotlin("test"))
            implementation("org.jetbrains.kotlinx:kotlinx-coroutines-test:1.11.0")
        }
    }
}

// Golden files shared with the Rust round-trip test (ARC-011).
tasks.withType<Test>().configureEach {
    systemProperty("golden.dir", rootDir.resolve("../protocol/golden").absolutePath)
}
