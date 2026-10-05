//! Request helpers: typed input, URLs and content negotiation.

use laravel::Request;
use laravel::axum::body::Body;
use serde::Deserialize;

fn request(uri: &str, headers: &[(&str, &str)]) -> Request {
    let mut builder = http::Request::get(uri);
    if !headers.iter().any(|(name, _)| *name == "host") {
        builder = builder.header("host", "example.com");
    }
    for (name, value) in headers {
        builder = builder.header(*name, *value);
    }
    Request::from_http(builder.body(Body::empty()).unwrap())
}

#[derive(Debug, PartialEq, Deserialize)]
#[serde(rename_all = "snake_case")]
enum Status {
    Active,
    Archived,
}

#[test]
fn input_values_are_read_as_types() {
    let request = request(
        "/search?status=archived&max_price=9.99&page=2&exact=true&tags[]=a&tags[]=b&empty=",
        &[],
    );

    assert_eq!(request.get::<Status>("status").unwrap(), Some(Status::Archived));
    assert_eq!(request.get::<f64>("max_price").unwrap(), Some(9.99));
    assert_eq!(request.get::<u32>("page").unwrap(), Some(2));
    assert_eq!(request.get::<bool>("exact").unwrap(), Some(true));
    assert_eq!(
        request.get::<Vec<String>>("tags").unwrap(),
        Some(vec!["a".to_owned(), "b".to_owned()])
    );
    assert_eq!(request.get::<u32>("empty").unwrap(), None);
    assert_eq!(request.get::<u32>("missing").unwrap(), None);
    // Text that happens to look like a number stays text for a `String`.
    assert_eq!(request.get::<String>("page").unwrap().as_deref(), Some("2"));
}

#[test]
fn input_that_doesnt_fit_its_type_is_unprocessable() {
    let request = request("/search?status=deleted&page=two", &[]);

    let error = request.get::<Status>("status").unwrap_err();
    assert_eq!(error.status(), 422);
    let error = request.get::<u32>("page").unwrap_err();
    assert_eq!(error.status(), 422);
    assert!(
        format!("{:?}", error.downcast_ref::<laravel::http::InvalidInput>().unwrap()).contains("page"),
        "the field is named"
    );
}

#[test]
fn urls_change_their_query() {
    let request = request("/users?sort=email&page=3&filters[role]=admin", &[]);

    assert_eq!(
        request.full_url_with_query([("sort", "name"), ("dir", "asc")]),
        "http://example.com/users?page=3&filters%5Brole%5D=admin&sort=name&dir=asc"
    );
    assert_eq!(
        request.full_url_without_query(["page", "filters"]),
        "http://example.com/users?sort=email"
    );
    assert_eq!(
        request.full_url_without_query(["sort", "page", "filters"]),
        "http://example.com/users"
    );
}

#[test]
fn the_host_and_scheme_are_known() {
    let request = request("/", &[("host", "shop.example.com:8443")]);

    assert_eq!(request.host(), "shop.example.com");
    assert!(!request.is_secure());
}

#[test]
fn accepted_types_are_ordered_by_preference() {
    let request = request(
        "/",
        &[("accept", "text/html;q=0.8, application/json, text/csv;q=0, */*;q=0.1")],
    );

    assert_eq!(request.acceptable_types(), ["application/json", "text/html", "*/*"]);
    assert!(request.wants_json());
}

#[test]
fn clients_get_the_type_they_prefer() {
    let agent = request("/", &[("accept", "text/markdown, text/html;q=0.9")]);
    assert_eq!(agent.prefers(&["text/html", "text/markdown"]), Some("text/markdown"));
    assert_eq!(agent.prefers(&["json"]), None);

    let browser = request("/", &[("accept", "text/html,application/xhtml+xml,*/*;q=0.8")]);
    assert_eq!(browser.prefers(&["text/markdown", "text/html"]), Some("text/html"));
    assert_eq!(browser.prefers(&["json", "csv"]), Some("json"), "`*/*` takes the first");

    let api = request("/", &[("accept", "application/json")]);
    assert_eq!(
        api.prefers(&["application/vnd.api+json"]),
        Some("application/vnd.api+json")
    );
    assert_eq!(api.prefers(&["html", "json"]), Some("json"));

    assert_eq!(request("/", &[]).prefers(&["html"]), None);
}

#[test]
fn clients_accept_what_their_header_allows() {
    let csv = request("/", &[("accept", "text/*")]);
    assert!(csv.accepts(&["text/csv"]));
    assert!(csv.accepts(&["csv"]));
    assert!(!csv.accepts(&["application/pdf"]));

    assert!(
        request("/", &[]).accepts(&["application/pdf"]),
        "no `Accept` accepts anything"
    );
    assert!(request("/", &[("accept", "*/*")]).accepts(&["application/pdf"]));
    assert!(!request("/", &[("accept", "text/csv;q=0")]).accepts(&["text/csv"]));
}
