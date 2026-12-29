// LinPlayer 核心层。各端共用,编译成 C ABI 库被 Kotlin/JNI、C#/P-Invoke、Swift 加载。
//
// **零第三方依赖是刻意的**。
// 依赖越少,三端交叉编译时能出问题的地方就越少。
module linplayer/core

go 1.27

require github.com/skip2/go-qrcode v0.0.0-20200617195104-da1b6568686e
