# The README's examples, compiled

The README shows its example as you would write it. Here it has what it needs around it to compile, in lines starting
with `#` that rustdoc hides: `cargo test --doc` compiles it, and `tests/readme.rs` checks that both READMEs show the
same code, the German one with its comments translated. The guide's examples, in `docs/guide.md`, are compiled as part
of the crate's documentation.

## Example 1 – Quick start

```rust,no_run
# laravel::Application::configure().with_providers(|providers| {
use laravel_rust_multi_tenant::TenancyServiceProvider;

providers.add(TenancyServiceProvider::new().central_hosts(["admin.example.com"]));
# });
```
