import org.jetbrains.kotlin.gradle.dsl.JvmTarget

plugins { alias(libs.plugins.kotlin.jvm) }

java {
    sourceCompatibility = JavaVersion.VERSION_11
    targetCompatibility = JavaVersion.VERSION_11
}
kotlin { compilerOptions { jvmTarget.set(JvmTarget.JVM_11) } }

dependencies {
    api(libs.coroutines.core)
    api(libs.serialization.json)
    testImplementation(libs.junit)
}

tasks.test {
    // The tests that talk to a real narsil are run when this names one, and again each time.
    val bin = providers.environmentVariable("NARSIL_BIN")
    inputs.property("narsil", bin.orElse(""))
    outputs.upToDateWhen { !bin.isPresent }
}
