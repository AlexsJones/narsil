plugins {
    alias(libs.plugins.android.application) apply false
    // (Named here, it is also the Kotlin that the Android plugin compiles with.)
    alias(libs.plugins.kotlin.jvm) apply false
    alias(libs.plugins.compose.compiler) apply false
}
