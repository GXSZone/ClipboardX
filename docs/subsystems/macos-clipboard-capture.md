# macOS 剪贴板捕获重试

[macOS 监听器](../../crates/platform/cbx-platform-macos/src/clipboard.rs) 使用 `NSPasteboard.changeCount` 观察系统剪贴板所有权变更。启动时的计数是基线。常规轮询发现变化后等待合并窗口，再读取当前计数并尝试捕获。

`capture_pasteboard_change` 使用 [ClipboardSequenceTracker](../../crates/platform/cbx-platform-shared/src/clipboard/watcher.rs) 处理结果。捕获成功或按策略略过时，仅确认本轮观察值。若后续轮询观察到更新的计数，仍须交给捕获流程处理。瞬态失败可在后续轮询重试，相同计数连续失败最多五轮。单轮内读剪贴板的锁竞争重试由共享捕获处理器负责。

当失败后发现计数已变更时，旧计数的预算不沿用到新计数。状态测试 `pasteboard_capture_retries_busy_counts_and_preserves_newer_counts` 覆盖瞬态失败、预算耗尽、策略略过与读取期间的新写入。

Apple 将 `changeCount` 定义为所有权变化计数。轮询可能合并连续写入，无法据此读取已经被覆盖的旧内容。[NSPasteboard.changeCount](https://developer.apple.com/documentation/appkit/nspasteboard/changecount)
