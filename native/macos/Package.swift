// swift-tools-version: 5.9

import PackageDescription

let package = Package(
  name: "DeepChatMac",
  platforms: [.macOS(.v12)],
  products: [
    .library(name: "DeepChatHostProtocol", targets: ["DeepChatHostProtocol"]),
    .library(name: "DeepChatDesign", targets: ["DeepChatDesign"]),
    .executable(name: "DeepChatDesignGallery", targets: ["DeepChatDesignGallery"]),
    .executable(name: "DeepChatMac", targets: ["DeepChatMacApp"])
  ],
  targets: [
    .target(name: "DeepChatHostProtocol"),
    .target(name: "DeepChatDesign"),
    .executableTarget(name: "DeepChatDesignGallery", dependencies: ["DeepChatDesign"]),
    .executableTarget(name: "DeepChatMacApp", dependencies: ["DeepChatDesign", "DeepChatHostProtocol"]),
    .testTarget(name: "DeepChatDesignTests", dependencies: ["DeepChatDesign"]),
    .testTarget(name: "DeepChatHostProtocolTests", dependencies: ["DeepChatHostProtocol"]),
    .testTarget(name: "DeepChatMacAppTests", dependencies: ["DeepChatMacApp"]),
  ]
)
