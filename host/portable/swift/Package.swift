// swift-tools-version: 5.9
import PackageDescription

let package = Package(
    name: "Vibeshine",
    platforms: [.macOS(.v12)],
    products: [
        .library(name: "Vibeshine", targets: ["Vibeshine"]),
        .library(name: "SwiftController", type: .dynamic, targets: ["SwiftController"]),
    ],
    targets: [
        .systemLibrary(name: "CVibeshine"),
        .target(name: "Vibeshine", dependencies: ["CVibeshine"]),
        .target(name: "SwiftController", dependencies: ["Vibeshine"], path: "Examples/SwiftController"),
        .testTarget(name: "VibeshineTests", dependencies: ["Vibeshine", "CVibeshine"]),
    ]
)
