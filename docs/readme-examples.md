# The README's examples, compiled

The README shows each example as you would write it. Here each one, under the README's section it stands in, has
what it needs around it to compile, in lines starting with `#` that rustdoc hides: `cargo test --doc` compiles them,
and `tests/readme.rs` checks that both READMEs show the same code as these, the German one with its comments
translated.

## Example 1 – the introduction

```rust,no_run
# laravel::Application::configure().with_providers(|providers| {
use laravel_rust_multi_tenant::TenancyServiceProvider;

providers.add(TenancyServiceProvider::new().central_hosts(["admin.example.com"]));
# });
```

## Example 2 – Register the provider

```rust,no_run
# use laravel_rust_multi_tenant::TenancyServiceProvider;
# laravel::Application::configure()
// src/app.rs
.with_providers(|providers| {
    providers.add(TenancyServiceProvider::new());
})
# ;
```

## Example 3 – Error pages in the visitor's language

```rust,no_run
use laravel::http::{Next, middleware};
use laravel::prelude::*;
use laravel_rust_localization::{Detector, Scope, Translator};

/// The refusal of a host, rendered in the visitor's language.
#[middleware]
async fn refusals_in_the_visitors_language(request: Request, next: Next) -> laravel::Result<Response> {
    let translator = laravel::resolve::<Translator>().await?;
    let detector = laravel::resolve::<Detector>().await?;
    let scope = Scope::new((*translator).clone(), detector.detect(&request).locale)
        .with_supported(detector.supported().to_vec());
    let page = !request.expects_json();
    let response = next.run(request).await;

    let status = response.status();
    let page_name = match status {
        StatusCode::NOT_FOUND => "errors.404",
        StatusCode::SERVICE_UNAVAILABLE => "errors.503",
        _ => return Ok(response),
    };
    if !page || response.headers().contains_key("content-type") {
        return Ok(response);
    }

    Ok(scope.run(async move { (status, view(page_name, ())).into_response() }).await)
}

# laravel::Application::configure().with_middleware(|middleware, _| {
// In `with_middleware`, which runs after the providers: before the package's check.
middleware.prepend(refusals_in_the_visitors_language);
# });
```

## Example 4 – A tenant

```rust,no_run
# use laravel_rust_multi_tenant::TenancyServiceProvider;
# fn main() {
# let _ =
TenancyServiceProvider::new()
    .subdomains_of("example.com")       // acme.example.com instead of a subdomain of APP_URL's host
    .reserved(["billing", "status"])    // more labels no tenant gets
    .setup_command("tenant:setup")      // run in the new tenant's process, with --admin <email>
# ;
# }
```

## Example 5 – A customer's own domain

```rust,no_run
# use std::time::Duration;
# use laravel_rust_multi_tenant::{DomainChecks, TenancyServiceProvider};
# fn main() -> Result<(), std::net::AddrParseError> {
# let _ =
TenancyServiceProvider::new()
    .domain_checks(
        DomainChecks::new()
            .new_every(Duration::from_mins(10))       // a new domain, until it shows its record
            .new_for(Duration::from_hours(72))        // how long a claim may wait for its proof
            .recheck_every(Duration::from_hours(24))  // a proven one
            .lapse_after(Duration::from_hours(7 * 24)),
    )
    .nameservers(["10.0.0.53:53".parse()?])           // instead of the system's, as for a split DNS
# ;
# Ok(())
# }
```

## Example 6 – Deleting a tenant

```rust,no_run
# use laravel::event::{Event, listener};
# use laravel::queue::{Queueable, job};
# use laravel_rust_multi_tenant::TenantDeleted;
# #[derive(Debug, Queueable)]
# struct DeleteTenantFiles { tenant_id: i64 }
# #[job(name = "tenants.delete_files")]
# impl DeleteTenantFiles {
#     async fn handle(self) -> laravel::Result<()> { Ok(()) }
# }
#[listener]
async fn delete_its_files(deleted: Event<TenantDeleted>) -> laravel::Result<()> {
    DeleteTenantFiles { tenant_id: deleted.tenant_id }.dispatch().await?;
    Ok(())
}
# fn main() {}
```

## Example 7 – The console

```rust,no_run
# mod user { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/doctests/user.rs")); }
# use user::User;
# struct Billing;
# impl Billing { async fn is_on() -> laravel::Result<bool> { Ok(true) } }
use laravel_rust_multi_tenant::{TenantAction, TenantChange, TenantOperator, TenantSetting};

impl TenantOperator for User {
    async fn may_operate_tenants(&self) -> laravel::Result<bool> {
        Ok(self.is_super_admin)
    }

    async fn noted(&self, change: TenantChange) -> laravel::Result<()> {
        // `change.action.name()` is `tenants.created`, `tenants.suspended` and so on; `TenantAction::ALL` lists them.
        Ok(())
    }

    // Optional: read and set in the tenant's scope, as on its own pages.
    async fn tenant_settings(&self) -> laravel::Result<Vec<TenantSetting>> {
        Ok(vec![TenantSetting::switch("billing", "app.modules.billing", Billing::is_on().await?)])
    }
}

# fn main() {
# laravel::Application::configure().with_routing(|routing, _| {
routing.web(|route| {
    route.prefix("/super-admin").group(laravel_rust_multi_tenant::routes::<User>);
});
# });
# }
```

## Example 8 – Running as a tenant

```rust,no_run
# mod user { include!(concat!(env!("CARGO_MANIFEST_DIR"), "/docs/doctests/user.rs")); }
# use user::User;
# use laravel_rust_multi_tenant::Tenant;
# async fn example(tenant: Tenant) -> laravel::Result<()> {
use laravel_rust_multi_tenant::{current, run};

let users = run(&tenant, async { User::query().count().await }).await??;

if let Some(tenant) = current() {
    // a request to one of the tenant's hosts, or code inside `run`
}
# Ok(())
# }
```
