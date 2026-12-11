// swift-tools-version: 5.9

import PackageDescription

let package = Package(
  name: "DeepChatMac",
  platforms: [.macOS(.v12)],
  products: [
    .library(name: "DeepChatHostProtocol", targets: ["DeepChatHostProtocol"]),
    .executable(name: "DeepChatMac", targets: ["DeepChatMacApp"])
  ],
  targets: [
    .target(name: "DeepChatHostProtocol"),
    .executableTarget(name: "DeepChatMacApp", dependencies: ["DeepChatHostProtocol"]),
    .testTarget(name: "DeepChatHostProtocolTests", dependencies: ["DeepChatHostProtocol"]),
  ]
)
