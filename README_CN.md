# swmr-barrier

为单写多读协议提供显式的轻、重屏障。默认支持 `no_std`；启用可选的 `loom` 特性后，便携后端改用 Loom 模拟的全栅栏。[English](https://github.com/shaogme/swmr-barrier/blob/main/README.md)

## 在启动读者之前选择后端

| 后端 | 读侧 `light()` | 写侧 `try_heavy()` |
| --- | --- | --- |
| `Portable` | `SeqCst` 全栅栏 | `SeqCst` 全栅栏，总是返回 `Ok(())` |
| `Accelerated` | 仅编译器栅栏；具体类型调用不读取后端状态、不做运行时分派 | 调用系统屏障；Linux 系统调用失败时返回错误 |

`Accelerated::try_init()` 显式探测系统能力。Linux 优先注册并验证 private expedited `membarrier`，初始化时可退回 global（旧名 shared）命令。Windows 查找 `FlushProcessWriteBuffers`，该系统 API 无返回状态。其他目标及 Loom 返回 `BarrierError::Unsupported`。库不会在加载时执行初始化，也不保留可变的全局后端状态。

同一个协议的读写两端必须使用同一已选后端。以下是 API 调用示意，不是完整的并发协议：

```rust
use swmr_barrier::{Accelerated, Backend, BarrierError, Portable};

fn run<B: Backend>(barrier: B) -> Result<(), BarrierError> {
    barrier.light();       // 读侧协议要求执行屏障的位置
    barrier.try_heavy()?;  // 写侧必须确认屏障成功
    Ok(())
}

fn main() -> Result<(), BarrierError> {
    match Accelerated::try_init() {
        Ok(backend) => run(backend),
        Err(_) => run(Portable),
    }
}
```

不需要加速、或希望应用状态只存一个非泛型后端时，可直接使用 `Portable`。有常驻读循环或批量查询时，在循环或批次外匹配一次，再把具体后端传给泛型函数。使用枚举统一非泛型句柄时，逐次调用就仍需分派；两种具体后端也可能增加代码体积。

## 从 0.1 迁移与错误处理

- 旧自由函数替换为 `backend.light()` 和 `backend.try_heavy()`；用显式初始化结果代替 `is_accelerated()`。
- 可以在任何读者开始前选择便携回退。不能在已有读者仍使用旧后端时直接切换，除非协议能证明切换安全。
- **写侧加速屏障失败，不代表屏障已经执行。** 不得继续依赖它做回收或发布；例如保留退休对象并报告错误。只给写侧补本地栅栏，无法代替对只运行编译器栅栏的读者生效的系统操作。
- 加速轻屏障不产生硬件栅栏。并发安全仍依赖调用方的原子操作、对象寿命和协议不变量。Loom 只模拟便携版全栅栏，不模拟内核行为。

参考：[Linux membarrier](https://docs.kernel.org/scheduler/membarrier.html)、[Windows FlushProcessWriteBuffers](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-flushprocesswritebuffers)、[Rust compiler_fence](https://doc.rust-lang.org/core/sync/atomic/fn.compiler_fence.html)。
