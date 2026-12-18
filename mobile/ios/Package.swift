// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "UApp",
    platforms: [
        .iOS(.v14)
    ],
    products: [
        .library(
            name: "CUApp",
            targets: ["CUApp"]
        ),
        .executable(
            name: "UApp",
            targets: ["UApp"]
        )
    ],
    targets: [
        .target(
            name: "CUApp",
            path: "Sources/CUApp",
            publicHeadersPath: "include",
            cSettings: [
                .define("main", to: "u_program_main"),
                .define("U_PROGRAM_MAIN", to: "u_program_main")
            ]
        ),
        .executableTarget(
            name: "UApp",
            dependencies: ["CUApp"],
            path: "Sources/UApp"
        )
    ]
)
