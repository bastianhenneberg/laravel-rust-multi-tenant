//! Stand-in for wish F9, a scheduled command that doesn't overflow a debug build's stack (laravel/rust-framework#1278).
//!
//! laravel-rust 0.4 runs a scheduled command deep in its own frames, which in a debug build take most of the 2 MiB of a
//! runtime's or a test's thread. Once the framework runs it on a stack of its own, or in smaller frames, call the work
//! directly and drop this file.

/// Starts `work` in a task of its own, which begins at the foot of a thread's stack, and waits for it. The work's
/// future is made and boxed only in the new task: made here, it would take a frame of its size on the deep stack first.
pub(crate) async fn in_own_task<T, Work>(work: impl FnOnce() -> Work + Send + 'static) -> laravel::Result<T>
where
    T: Send + 'static,
    Work: Future<Output = laravel::Result<T>> + Send + 'static,
{
    laravel::task::spawn(async move { Box::pin(work()).await }).await?
}
