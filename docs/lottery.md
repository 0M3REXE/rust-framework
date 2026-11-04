# Lottery

- [Introduction](#introduction)
- [Drawing](#drawing)
- [Testing](#testing)

<a name="introduction"></a>
## Introduction

A lottery decides whether something happens, with odds such as 1 in 100. Laravel Omega uses one to clean up expired [sessions](session.md#the-database-session-table) on 2 requests in 100. Your code can use one too, for example to roll a [feature](feature-flags.md) out to 1 user in 100, or to sample a small share of requests for extra logging.

<a name="drawing"></a>
## Drawing

`Lottery::odds(wins, out_of)` holds the odds, and `draw` returns `true` when the draw wins:

```rust
use laravel::lottery::Lottery;

if Lottery::odds(1, 100).draw() {
    tracing::info!("this request was sampled");
}
```

Each draw is random and independent. When `wins` is 0, the draw always loses. When `wins` is equal to or greater than `out_of`, it always wins. Odds out of 0 always lose.

`Lottery` is also a plain value with `wins` and `out_of` fields, so a config section can hold it. The session config's `lottery` field is `Lottery { wins: 2, out_of: 100 }` by default:

```rust
config.session.lottery = Lottery::odds(1, 50);
```

<a name="testing"></a>
## Testing

Random results make tests flaky. These functions decide the results of every draw in the test's application, including the session cleanup draw and the draws in your features:

| Function | Draws |
| --- | --- |
| `Lottery::always_win()` | Every draw wins, whatever its odds |
| `Lottery::always_lose()` | Every draw loses, whatever its odds |
| `Lottery::fix([true, false])` | The next draws have these results, in order. After the last one, draws are random again |
| `Lottery::determine_results_normally()` | Draws are random again |

`Lottery::fix` gives its results to the application's draws in the order they happen, whichever code draws. In an HTTP test, middleware such as [`ShareFeatures`](feature-flags.md#sharing-features-with-pages) can draw before your handler does. To pin one feature's value, use [`feature::fake`](feature-flags.md#testing).

Call them in the application's context:

```rust
use laravel::Application;
use laravel::lottery::Lottery;
use laravel::testing::MakesHttpRequests;

#[laravel::test]
async fn sampled_requests_are_logged(app: Application) {
    Lottery::always_win();

    app.get("/").await.assert_ok();
}
```

Each application decides its own results. Tests run in parallel, and each one gets its own application, so one test's `always_win` doesn't change the draws in another test. A draw outside any application, such as in a test without one, is always random.
