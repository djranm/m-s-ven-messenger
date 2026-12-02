allprojects {
    repositories {
        google()
        mavenCentral()
    }
}

val newBuildDir: Directory =
    rootProject.layout.buildDirectory
        .dir("../../build")
        .get()
rootProject.layout.buildDirectory.value(newBuildDir)

subprojects {
    val newSubprojectBuildDir: Directory = newBuildDir.dir(project.name)
    project.layout.buildDirectory.value(newSubprojectBuildDir)
}
if (file("/etc/chimera-release").isFile) {
    project(":jni").run {
        pluginManager.withPlugin("com.android.library") {
            extensions.configure<com.android.build.gradle.LibraryExtension> {
                defaultConfig.externalNativeBuild.cmake.arguments.addAll(listOf(
                    "-DCMAKE_EXE_LINKER_FLAGS=--ld-path=/usr/bin/ld.lld",
                    "-DCMAKE_SHARED_LINKER_FLAGS=--ld-path=/usr/bin/ld.lld",
                ))
            }
        }
    }
}
subprojects {
    project.evaluationDependsOn(":app")
}

tasks.register<Delete>("clean") {
    delete(rootProject.layout.buildDirectory)
}
