# Tracing

- [Introduction](#introduction)
- [Exporting traces](#exporting-traces)
    - [Sentry](#sentry)
    - [Sampling](#sampling)
- [What's traced](#whats-traced)
- [Your own spans](#your-own-spans)
- [Traces across services](#traces-across-services)
- [Exporting another way](#exporting-another-way)

<a name="introduction"></a>
## Introduction

When a page is slow, a trace shows you where the time went. Each query, cache read, and outgoing request is a timed span inside the request's span, so you can see which one took the longest. Laravel Rust exports traces with [OpenTelemetry](https://opentelemetry.io) to any tool that accepts OTLP, such as Sentry, Honeycomb, Grafana Tempo, or Jaeger.

There's nothing to instrument. Every request, console command, queued job, outgoing request, query, cache operation, and Redis command is already a span, so you may turn on the exporter and start reading traces.

<a name="exporting-traces"></a>
## Exporting traces

To export traces, enable Laravel Rust's `opentelemetry` feature in your `Cargo.toml`:

```toml
laravel-rust = { version = "0.1", features = ["opentelemetry"] }
```

Then set OpenTelemetry's standard environment variables in your `.env`. Laravel Rust exports traces once an endpoint is set:

```ini
OTEL_SERVICE_NAME=storefront
OTEL_EXPORTER_OTLP_ENDPOINT=http://localhost:4318
```

| Variable | What it does |
| --- | --- |
| `OTEL_EXPORTER_OTLP_ENDPOINT` | The base URL to send traces to. Laravel Rust adds `/v1/traces`. |
| `OTEL_EXPORTER_OTLP_TRACES_ENDPOINT` | The full URL to send traces to, instead of the base URL. |
| `OTEL_EXPORTER_OTLP_HEADERS`, `OTEL_EXPORTER_OTLP_TRACES_HEADERS` | Headers to send, such as an API key: `x-api-key=secret`. |
| `OTEL_SERVICE_NAME` | The name your tracing tool groups your traces under. Your `APP_NAME` by default. |
| `OTEL_RESOURCE_ATTRIBUTES` | More attributes for your service, such as `deployment.environment.name=production`. |
| `OTEL_SDK_DISABLED` | Set to `true` to stop exporting, and keep the endpoint set. |

Laravel Rust sends spans in batches, in the background, so requests never wait for your tracing tool. If the tool is unreachable, your application still runs, and logs a warning. When a console command finishes or the server stops, Laravel Rust exports the spans that are still waiting.

<a name="sentry"></a>
### Sentry

[Sentry](https://sentry.io) accepts traces over OTLP. Find your project's OTLP traces endpoint and public key under **Client Keys (DSN)** in the project's settings, then set them in your `.env`:

```ini
OTEL_EXPORTER_OTLP_TRACES_ENDPOINT=https://o123456.ingest.us.sentry.io/api/7891011/integration/otlp/v1/traces
OTEL_EXPORTER_OTLP_TRACES_HEADERS="x-sentry-auth=sentry sentry_key=your-public-key"
```

To send errors to Sentry too, add Sentry's `tracing` layer, as [Logging](logging.md#sentry) shows.

<a name="sampling"></a>
### Sampling

By default, Laravel Rust exports every trace. A busy application may keep only some of its traces to save on storage, with a sampler:

```ini
OTEL_TRACES_SAMPLER=parentbased_traceidratio
OTEL_TRACES_SAMPLER_ARG=0.1
```

With these settings, Laravel Rust keeps one in ten of the traces that start in your service. For a request that continues another service's trace, it follows that service's decision.

<a name="whats-traced"></a>
## What's traced

Laravel Rust names each span the way your tracing tool expects, and gives it the attributes of OpenTelemetry's semantic conventions:

| Span | Name |
| --- | --- |
| Each request | The method and route, such as `GET /users/{user}` |
| Each [console command](console.md) | The command's name, such as `reports:generate` |
| Each attempt of a [queued job](queues.md) | The job's name |
| Each [scheduled task](scheduling.md) | The task's description |
| Each [outgoing request](http-client.md) | The method, such as `GET` |
| Each [database](database.md) query | The statement, such as `SELECT` |
| Each [cache](cache.md) operation | The operation, such as `cache.get` |
| Each [Redis](redis.md) command | The command, such as `GET` |
| Each [email](mail.md#tracing-and-logging) rendered and sent | `mail.render` or `mail.send` |

A request that responds with a `5xx` status, a command that exits with an error, and a failed job attempt are marked as failed. Spans never include the values bound to a query, the arguments of a Redis command, or an email's addresses and body.

<a name="your-own-spans"></a>
## Your own spans

To time your own work, run it in a `tracing` span. Your span becomes a child of the current request's or command's span, and the queries and outgoing requests inside it become its children.

Say your application has an `invoices::generate` function that renders an order's invoice as a PDF. This handler times it in a span of its own:

```rust
use laravel::prelude::*;
use tracing::Instrument;

pub async fn download(Params(id): Params<i64>) -> laravel::Result<Response> {
    let order = Order::find_or_fail(id).await?;

    let pdf = invoices::generate(&order)
        .instrument(tracing::info_span!("generate_invoice", order.id = order.id))
        .await?;

    Ok(Response::new(pdf))
}
```

Laravel Rust exports spans at the `debug` level and above. Messages you [log](logging.md) inside a span become the span's events. Work you start with [`task::spawn`](tasks.md) stays in the span that started it.

<a name="traces-across-services"></a>
## Traces across services

When your services call each other, a trace may follow a request through all of them. Laravel Rust uses W3C Trace Context headers. A request that arrives with a `traceparent` header continues the trace the header names, and each [outgoing request](http-client.md) sends the header, so the services you call can continue your trace.

A [queued job](queues.md) continues the trace of the request or command that dispatched it, even when a worker on another server runs the job.

<a name="exporting-another-way"></a>
## Exporting another way

To export spans another way, such as over gRPC, build an OpenTelemetry tracer provider. Pass it to `tracer_provider` in `with_logging`, in `src/app.rs`:

```rust
use opentelemetry_sdk::trace::SdkTracerProvider;

let provider = SdkTracerProvider::builder()
    .with_batch_exporter(example_exporter)
    .build();

Application::configure()
    .with_logging(move |logging, _| {
        logging.tracer_provider(provider);
    })
```

Laravel Rust then uses your provider instead of the exporter that the `OTEL_*` variables configure, and shuts it down when your application exits. Use the same version of the `opentelemetry_sdk` crate as Laravel Rust.
