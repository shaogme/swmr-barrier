# swmr-barrier

为单写多读协议提供显式的轻、重屏障。原生构建支持 `no_std`。仅显式传入 `--cfg swmr_loom` 时才替换为 Loom 栅栏。[English](https://github.com/shaogme/swmr-barrier/blob/main/README.md)

## 在启动读者之前选择后端

| 后端 | 读侧 `light()` | 写侧 `try_heavy()` |
| --- | --- | --- |
| `Portable` | `SeqCst` 全栅栏 | `SeqCst` 全栅栏，总是返回 `Ok(())` |
| `Accelerated` | 仅编译器栅栏；具体类型调用不读取后端状态、不做运行时分派 | 调用系统屏障；Linux 系统调用失败时返回错误 |

`Accelerated::try_init()` 显式探测系统能力。Linux 优先注册并验证 private expedited `membarrier`，初始化时可退回 global（旧名 shared）命令。Windows 查找 `FlushProcessWriteBuffers`，该系统 API 无返回状态。其他目标及显式模型构建返回 `BarrierError::Unsupported`。库不会在加载时执行初始化，也不保留可变的全局后端状态。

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

## 选择作用域与检查失败原因

`try_init()` 保留原回退策略。使用 `try_init_with(InitPolicy::ProcessOnly)` 时，Linux **连初始化试执行都不会使用 global**，Windows 的进程级操作不受影响。需要诊断结果时，只探测一次并复用返回的后端：

```rust
use swmr_barrier::{Accelerated, InitPolicy};

let report = Accelerated::probe(InitPolicy::ProcessOnly);
match report.result {
    Ok(backend) => println!("已选择 {:?}", backend.kind()),
    Err(error) => eprintln!("初始化失败：{error}"),
}
```

使用 `InitPolicy::AllowGlobal` 时，若 private 失败后试用 global，不论后者成功与否，`report.private_failure` 都保留前因。`ProbeError` 区分 Linux 的查询、注册、首次试执行及 errno，也区分 Windows 查找模块或导出失败及其 GetLastError。普通构造函数仍返回 `BarrierError`。后端选定后命令不再改变，Linux 后续执行错误从 `try_heavy()` 返回。Windows 初始化只查找导出，执行时系统 API 无错误返回值。

## 屏障配对的保证

两个独立的原子标志初值均为零，各写一次。同一进程的读写线程使用同一后端：

| 读者 | 写者 |
| --- | --- |
| `active.store(1, Release)` | `published.store(1, Release)` |
| `backend.light()` | `backend.try_heavy()?` |
| `published.load(Acquire)` | `active.load(Acquire)` |

重屏障**成功**后，双方不能同时读到零。这里不承诺减弱原子顺序后仍有相同保证，也不等于完整的回收算法证明。

* `Portable` 两端都使用 Rust 的 `fence(SeqCst)`。
* 加速读侧的 `compiler_fence` **单独不能实现线程间同步**。配对还依赖编译器保留相邻原子访问的次序，以及 [Linux membarrier](https://man7.org/linux/man-pages/man2/membarrier.2.html) 或 [Windows FlushProcessWriteBuffers](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-flushprocesswritebuffers) 对参与线程的排序保证。不能把它们当作任意两个处于 Rust 全局 SeqCst 序列中的栅栏。
* 在回收协议中，`published` 表示重屏障**之前**已发布的新状态，而不是扫描活跃读者**之后**才推进的回收水位。屏障失败就跳过依赖它的扫描、水位推进和释放；已发布的写入不会回滚，应重试回收而非写入。注册成功也不能排除后续 [Linux 分配失败](https://github.com/torvalds/linux/blob/v6.12/kernel/sched/membarrier.c#L299-L341)。

## 从 0.1 迁移与错误处理

- 旧自由函数替换为 `backend.light()` 和 `backend.try_heavy()`；用显式初始化结果代替 `is_accelerated()`。
- 可以在任何读者开始前选择便携回退。不能在已有读者仍使用旧后端时直接切换，除非协议能证明切换安全。
- **写侧加速屏障失败，不代表屏障已经执行。** 不得继续依赖它做回收或发布；例如保留退休对象并报告错误。只给写侧补本地栅栏，无法代替对只运行编译器栅栏的读者生效的系统操作。
- 加速轻屏障不产生硬件栅栏。并发安全仍依赖调用方的原子操作、对象寿命和协议不变量。Loom 只模拟便携版全栅栏，不模拟内核行为。

参考：[Linux membarrier](https://docs.kernel.org/scheduler/membarrier.html)、[Windows FlushProcessWriteBuffers](https://learn.microsoft.com/en-us/windows/win32/api/processthreadsapi/nf-processthreadsapi-flushprocesswritebuffers)、[Rust compiler_fence](https://doc.rust-lang.org/core/sync/atomic/fn.compiler_fence.html)。

## 原生测试与模型验证

```sh
cargo test --locked
# Linux、Windows 原生压力测试，要求至少两个可用逻辑 CPU。
SWMR_STRESS=1 SWMR_REQUIRE_ACCELERATED=1 cargo test --locked --release --test integration_test store_load -- --show-output --test-threads=1
# 所有参与协议的 crate 一起使用独立的模型构建。
RUSTFLAGS="--cfg swmr_loom" RUSTDOCFLAGS="--cfg swmr_loom" cargo test --release --locked --test loom_test -- --show-output
```

自 0.2.2 起，本 crate 不再提供 Cargo 的 `loom` 特性。升级前请移除对 `swmr-barrier/loom` 的转发；如果旧版依赖仍请求该特性，请更新该依赖，或暂留在 0.2.1。请把 `--cfg swmr_loom` 传给整个 Rust 依赖图。运行 `swmr-cell` 或 `smr-swap` 等下游 crate 的模型测试时，仍按需启用它们各自的 `loom` 特性，避免把 Loom 原子与未建模的栅栏混用。Loom 只验证便携协议。原生压力测试会检查工作线程绑定的 CPU，报告实际选用的系统命令和成功轮次。Linux 4.9.161 的单 vCPU QEMU 测试仅验证兼容性，不是跨核证据。

`cargo run --release --locked --example barrier_latency` 单列首次初始化时间，将两个线程绑定到不同的可用逻辑 CPU 后分别测量重复探测与稳定期重屏障的 p50/p99。默认限于进程内，显式传入 `-- --allow-global` 才允许可能昂贵的全局试执行。墙钟耗时包含计时和调度开销，不能据此推断系统吞吐量。
