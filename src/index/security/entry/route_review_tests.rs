//! Tests for the findings of the review of the route entry points.

use super::tests::{assert_scales_linearly, entries, entries_timed, entries_timed_repeated};
use super::{EntryKind, EntryPoint, GuardsUnknownReason, MAX_GUARDS};
use crate::core::Language;
use std::fmt::Write;

fn row(entry: &EntryPoint) -> String {
    let (method, path) = entry.route.as_ref().map_or(("-", "-"), |route| {
        (route.method.as_str(), route.path_text())
    });
    let handler = entry.symbol.as_deref().map_or("-", |symbol| {
        symbol.rsplit(['#', '.']).next().unwrap_or(symbol)
    });
    format!("{} {method} {path} {handler}", entry.framework)
}

fn http_rows(language: Language, files: &[(&str, &str)]) -> Vec<String> {
    let mut rows: Vec<String> = entries(language, files)
        .iter()
        .filter(|entry| entry.kind == EntryKind::HttpHandler)
        .map(row)
        .collect();
    rows.sort();
    rows
}

fn go(imports: &str, body: &str) -> String {
    format!(
        "package p\n\nimport (\n\t\"net/http\"\n{imports}\n)\n\nfunc auth(next http.Handler) http.Handler {{ return next }}\nfunc first(w http.ResponseWriter, r *http.Request) {{}}\nfunc second(w http.ResponseWriter, r *http.Request) {{}}\nfunc third(w http.ResponseWriter, r *http.Request) {{}}\n\n{body}\n"
    )
}

const CHI: &str = "\t\"github.com/go-chi/chi/v5\"";
const MUX: &str = "\t\"github.com/gorilla/mux\"";

fn go_rows(imports: &str, body: &str) -> Vec<String> {
    let source = go(imports, body);
    http_rows(Language::Go, &[("main.go", &source)])
}

fn only_go_entry(imports: &str, body: &str) -> EntryPoint {
    let source = go(imports, body);
    let mut found = entries(Language::Go, &[("main.go", &source)]);
    assert_eq!(
        found.len(),
        1,
        "{:?}",
        found.iter().map(row).collect::<Vec<_>>()
    );
    found.remove(0)
}

fn rails_rows(routes: &str, controllers: &str) -> Vec<String> {
    http_rows(
        Language::Ruby,
        &[
            ("config/routes.rb", routes),
            ("app/controllers/controllers.rb", controllers),
        ],
    )
}

fn draw(body: &str) -> String {
    format!("Rails.application.routes.draw do\n{body}\nend\n")
}

fn only_rails_entry(body: &str) -> EntryPoint {
    let routes = draw(body);
    let mut found = entries(Language::Ruby, &[("config/routes.rb", &routes)]);
    assert_eq!(
        found.len(),
        1,
        "{:?}",
        found.iter().map(row).collect::<Vec<_>>()
    );
    found.remove(0)
}

// Go: conditional middleware.

#[test]
fn a_chi_layer_in_a_condition_does_not_make_a_complete_list() {
    let entry = only_go_entry(
        CHI,
        "func routes(on bool) {\n\tr := chi.NewRouter()\n\tif on {\n\t\tr.Use(auth)\n\t}\n\tr.Get(\"/x\", first)\n}",
    );
    assert_eq!(entry.guards, ["auth"]);
    assert!(!entry.guards_complete);
    assert_eq!(
        entry.guards_unknown_reason,
        Some(GuardsUnknownReason::ConditionalMiddleware)
    );
}

#[test]
fn a_chi_layer_in_a_loop_does_not_make_a_complete_list() {
    let entry = only_go_entry(
        CHI,
        "func routes(all []int) {\n\tr := chi.NewRouter()\n\tfor range all {\n\t\tr.Use(auth)\n\t}\n\tr.Get(\"/x\", first)\n}",
    );
    assert_eq!(
        entry.guards_unknown_reason,
        Some(GuardsUnknownReason::ConditionalMiddleware)
    );
}

#[test]
fn a_chi_layer_in_a_case_does_not_make_a_complete_list() {
    let entry = only_go_entry(
        CHI,
        "func routes(n int) {\n\tr := chi.NewRouter()\n\tswitch n {\n\tcase 1:\n\t\tr.Use(auth)\n\t}\n\tr.Get(\"/x\", first)\n}",
    );
    assert_eq!(
        entry.guards_unknown_reason,
        Some(GuardsUnknownReason::ConditionalMiddleware)
    );
}

#[test]
fn a_conditional_layer_of_a_parent_reaches_the_routes_of_its_group() {
    let entry = only_go_entry(
        CHI,
        "func routes(on bool) {\n\tr := chi.NewRouter()\n\tif on {\n\t\tr.Use(auth)\n\t}\n\tr.Route(\"/a\", func(s chi.Router) {\n\t\ts.Get(\"/x\", first)\n\t})\n}",
    );
    assert_eq!(
        entry.guards_unknown_reason,
        Some(GuardsUnknownReason::ConditionalMiddleware)
    );
}

#[test]
fn a_layer_of_a_router_made_in_the_same_branch_is_not_conditional() {
    let entry = only_go_entry(
        CHI,
        "func routes(on bool) {\n\tif on {\n\t\tr := chi.NewRouter()\n\t\tr.Use(auth)\n\t\tr.Get(\"/x\", first)\n\t}\n}",
    );
    assert_eq!(entry.guards, ["auth"]);
    assert!(entry.guards_complete);
}

#[test]
fn a_layer_in_the_callback_of_a_group_is_not_conditional() {
    let entry = only_go_entry(
        CHI,
        "func routes() {\n\tr := chi.NewRouter()\n\tr.Route(\"/a\", func(s chi.Router) {\n\t\ts.Use(auth)\n\t\ts.Get(\"/x\", first)\n\t})\n}",
    );
    assert_eq!(entry.guards, ["auth"]);
    assert!(entry.guards_complete);
}

#[test]
fn a_layer_in_a_branch_that_always_runs_is_not_conditional() {
    let entry = only_go_entry(
        CHI,
        "func routes() {\n\tr := chi.NewRouter()\n\tif true {\n\t\tr.Use(auth)\n\t}\n\tr.Get(\"/x\", first)\n}",
    );
    assert_eq!(entry.guards, ["auth"]);
    assert!(entry.guards_complete);
}

// Go: registrations in branches.

#[test]
fn registrations_in_exclusive_branches_both_stay() {
    assert_eq!(
        go_rows(
            CHI,
            "func routes(on bool) {\n\tr := chi.NewRouter()\n\tif on {\n\t\tr.Get(\"/x\", first)\n\t} else {\n\t\tr.Get(\"/x\", second)\n\t}\n}"
        ),
        ["chi GET /x first", "chi GET /x second"]
    );
}

#[test]
fn a_registration_in_a_branch_does_not_replace_an_earlier_route() {
    assert_eq!(
        go_rows(
            CHI,
            "func routes(on bool) {\n\tr := chi.NewRouter()\n\tr.Get(\"/x\", first)\n\tif on {\n\t\tr.Get(\"/x\", second)\n\t}\n}"
        ),
        ["chi GET /x first", "chi GET /x second"]
    );
}

#[test]
fn a_later_registration_outside_a_branch_replaces_the_route_in_the_branch() {
    assert_eq!(
        go_rows(
            CHI,
            "func routes(on bool) {\n\tr := chi.NewRouter()\n\tif on {\n\t\tr.Get(\"/x\", first)\n\t}\n\tr.Get(\"/x\", second)\n}"
        ),
        ["chi GET /x second"]
    );
}

#[test]
fn two_registrations_in_one_branch_replace_each_other() {
    assert_eq!(
        go_rows(
            CHI,
            "func routes(on bool) {\n\tr := chi.NewRouter()\n\tif on {\n\t\tr.Get(\"/x\", first)\n\t\tr.Get(\"/x\", second)\n\t}\n}"
        ),
        ["chi GET /x second"]
    );
}

#[test]
fn echo_registrations_in_exclusive_branches_both_stay() {
    assert_eq!(
        go_rows(
            "\t\"github.com/labstack/echo/v4\"",
            "func h1(c echo.Context) error { return nil }\nfunc h2(c echo.Context) error { return nil }\nfunc routes(on bool) {\n\te := echo.New()\n\tif on {\n\t\te.GET(\"/x\", h1)\n\t} else {\n\t\te.GET(\"/x\", h2)\n\t}\n}"
        ),
        ["echo GET /x h1", "echo GET /x h2"]
    );
}

// Go: `net/http` catch-all patterns.

#[test]
fn a_catch_all_with_only_empty_and_one_segment_siblings_stays() {
    assert_eq!(
        go_rows(
            "",
            "func routes() {\n\tm := http.NewServeMux()\n\tm.HandleFunc(\"/x/{rest...}\", first)\n\tm.HandleFunc(\"/x/{$}\", second)\n\tm.HandleFunc(\"/x/{id}\", third)\n}"
        ),
        [
            "net/http ANY /x/{$} second",
            "net/http ANY /x/{id} third",
            "net/http ANY /x/{rest...} first",
        ]
    );
}

#[test]
fn a_catch_all_with_a_sibling_for_each_depth_gives_no_entry() {
    assert_eq!(
        go_rows(
            "",
            "func routes() {\n\tm := http.NewServeMux()\n\tm.HandleFunc(\"/x/{rest...}\", first)\n\tm.HandleFunc(\"/x/{$}\", second)\n\tm.HandleFunc(\"/x/{id}\", third)\n\tm.HandleFunc(\"/x/{id}/{tail...}\", third)\n}"
        ),
        [
            "net/http ANY /x/{$} second",
            "net/http ANY /x/{id} third",
            "net/http ANY /x/{id}/{tail...} third",
        ]
    );
}

// Go: gorilla/mux.

#[test]
fn an_empty_methods_matcher_does_not_hide_a_later_route() {
    assert_eq!(
        go_rows(
            MUX,
            "func routes() {\n\tr := mux.NewRouter()\n\tr.HandleFunc(\"/dead\", first).Methods()\n\tr.HandleFunc(\"/live\", second)\n}"
        ),
        ["gorilla/mux ANY /live second"]
    );
}

// Rails.

#[test]
fn an_inherited_public_action_has_the_handler_of_its_class() {
    let routes = draw("  get \"/x\", to: \"users#show\"");
    assert_eq!(
        rails_rows(
            &routes,
            "class ParentController\n  def show; end\nend\nclass UsersController < ParentController\nend\n"
        ),
        ["rails GET /x show"]
    );
}

#[test]
fn an_action_that_a_subclass_makes_public_has_the_handler_of_its_class() {
    let routes = draw("  get \"/x\", to: \"users#show\"");
    assert_eq!(
        rails_rows(
            &routes,
            "class ParentController\n  private\n  def show; end\nend\nclass UsersController < ParentController\n  public :show\nend\n"
        ),
        ["rails GET /x show"]
    );
}

#[test]
fn an_inherited_private_action_stays_hidden() {
    let routes = draw("  get \"/x\", to: \"users#show\"");
    assert_eq!(
        rails_rows(
            &routes,
            "class ParentController\n  private\n  def show; end\nend\nclass UsersController < ParentController\nend\n"
        ),
        ["rails GET /x -"]
    );
}

#[test]
fn the_nearest_definition_of_an_inherited_action_wins() {
    let routes = draw("  get \"/x\", to: \"c#show\"");
    let controllers = "class AController\n  def show; end\nend\nclass BController < AController\n  def show; end\nend\nclass CController < BController\nend\n";
    let found = entries(
        Language::Ruby,
        &[
            ("config/routes.rb", &routes),
            ("app/controllers/controllers.rb", controllers),
        ],
    );
    assert_eq!(found.len(), 1);
    assert_eq!(
        found[0].symbol.as_deref(),
        Some("app/controllers/controllers.rb#BController.show")
    );
}

#[test]
fn a_duplicate_key_of_a_literal_hash_keeps_the_last_value() {
    let routes = draw(
        "  { x: \"a#one\", y: \"a#three\", x: \"a#two\" }.each do |path, target|\n    get path, to: target\n  end",
    );
    let controllers = "class AController\n  def one; end\n  def two; end\n  def three; end\nend\n";
    assert_eq!(
        rails_rows(&routes, controllers),
        ["rails GET /x two", "rails GET /y three"]
    );
}

#[test]
fn a_string_key_and_a_symbol_key_of_a_hash_are_different_keys() {
    let routes = draw(
        "  { x: \"a#one\", \"x\" => \"a#two\" }.each do |path, target|\n    get path, to: target\n  end",
    );
    let controllers = "class AController\n  def one; end\n  def two; end\nend\n";
    assert_eq!(
        rails_rows(&routes, controllers),
        ["rails GET /x one", "rails GET /x two"]
    );
}

/// `Mapper#map_match` takes the first key that is a string as the path.
#[test]
fn only_the_first_hash_rocket_path_of_a_route_registers() {
    let routes = draw("  get \"/a\" => \"c#a\", \"/b\" => \"c#b\"");
    assert_eq!(
        rails_rows(
            &routes,
            "class CController\n  def a; end\n  def b; end\nend\n"
        ),
        ["rails GET /a a"]
    );
}

#[test]
fn a_local_with_a_literal_hash_is_a_request_constraint_and_not_a_guard() {
    let entry = only_rails_entry(
        "  rules = { host: \"example.test\" }\n  get \"/x\", to: redirect(\"/y\"), constraints: rules",
    );
    assert!(entry.guards.is_empty(), "{:?}", entry.guards);
    assert!(entry.guards_complete);
}

#[test]
fn a_local_with_a_constraint_object_stays_a_guard() {
    let entry = only_rails_entry(
        "  admin = AdminConstraint.new\n  get \"/x\", to: redirect(\"/y\"), constraints: admin",
    );
    assert_eq!(entry.guards, ["admin"]);
    assert!(entry.guards_complete);
}

#[test]
fn a_constant_constraint_stays_a_guard() {
    let entry = only_rails_entry("  get \"/x\", to: redirect(\"/y\"), constraints: AdminOnly");
    assert_eq!(entry.guards, ["AdminOnly"]);
    assert!(entry.guards_complete);
}

#[test]
fn a_local_with_an_unknown_value_is_not_a_named_guard() {
    let entry = only_rails_entry(
        "  rules = pick_rules\n  rules = other_rules\n  get \"/x\", to: redirect(\"/y\"), constraints: rules",
    );
    assert!(!entry.guards.iter().any(|guard| guard == "rules"));
    assert!(!entry.guards_complete);
    assert_eq!(
        entry.guards_unknown_reason,
        Some(GuardsUnknownReason::UnreadMiddleware)
    );
}

#[test]
fn a_name_with_no_assignment_is_not_a_named_guard() {
    let entry = only_rails_entry("  get \"/x\", to: redirect(\"/y\"), constraints: pick_rules");
    assert!(!entry.guards.iter().any(|guard| guard == "pick_rules"));
    assert!(!entry.guards_complete);
}

#[test]
fn a_block_constraint_with_a_hash_local_adds_no_guard() {
    let entry = only_rails_entry(
        "  rules = { host: \"example.test\" }\n  constraints rules do\n    get \"/x\", to: redirect(\"/y\")\n  end",
    );
    assert!(entry.guards.is_empty(), "{:?}", entry.guards);
    assert!(entry.guards_complete);
}

// Proof of the framework.

#[test]
fn a_next_verb_function_must_be_exported() {
    assert!(http_rows(
        Language::TypeScript,
        &[("app/x/route.ts", "function GET() {}\n")]
    )
    .is_empty());
    assert_eq!(
        http_rows(
            Language::TypeScript,
            &[("app/x/route.ts", "export async function GET() {}\n")]
        ),
        ["next GET /x GET"]
    );
    assert_eq!(
        http_rows(
            Language::TypeScript,
            &[("app/x/route.ts", "function POST() {}\nexport { POST };\n")]
        ),
        ["next POST /x POST"]
    );
}

#[test]
fn a_csharp_map_call_on_another_type_is_not_a_route() {
    let source = "class Fake {\n    public void MapGet(string path, System.Action handler) {}\n}\nclass C {\n    void H() {}\n    void F(Fake fake) {\n        fake.MapGet(\"/x\", H);\n    }\n}\n";
    assert!(http_rows(Language::CSharp, &[("a.cs", source)]).is_empty());
}

#[test]
fn a_csharp_map_call_on_a_web_application_is_a_route() {
    let top_level = "var builder = WebApplication.CreateBuilder(args);\nvar app = builder.Build();\napp.MapGet(\"/x\", () => 1);\n";
    assert_eq!(
        http_rows(Language::CSharp, &[("Program.cs", top_level)]),
        ["aspnet GET /x -"]
    );
    let extension = "static class Api {\n    public static void Map(this IEndpointRouteBuilder routes) {\n        routes.MapPost(\"/y\", () => 1);\n    }\n}\n";
    assert_eq!(
        http_rows(Language::CSharp, &[("Api.cs", extension)]),
        ["aspnet POST /y -"]
    );
    let group = "static class Api {\n    public static void Map(this IEndpointRouteBuilder routes) {\n        var api = routes.MapGroup(\"/api\");\n        api.MapGet(\"/z\", () => 1);\n    }\n}\n";
    assert_eq!(
        http_rows(Language::CSharp, &[("Api.cs", group)]),
        ["aspnet GET /z -"]
    );
}

#[test]
fn a_csharp_map_call_in_a_file_that_uses_asp_net_is_a_route() {
    let source = "using Microsoft.AspNetCore.Builder;\nclass Startup {\n    void Configure(object endpoints) {\n        endpoints.MapGet(\"/x\", () => 1);\n    }\n}\n";
    assert_eq!(
        http_rows(Language::CSharp, &[("Startup.cs", source)]),
        ["aspnet GET /x -"]
    );
}

#[test]
fn a_rust_verb_attribute_of_another_crate_is_not_a_route() {
    let source = "use my_macros::get;\n\n#[get(\"/x\")]\nfn handler() {}\n";
    assert!(http_rows(Language::Rust, &[("a.rs", source)]).is_empty());
    let unbound = "#[get(\"/x\")]\nfn handler() {}\n";
    assert!(http_rows(Language::Rust, &[("a.rs", unbound)]).is_empty());
}

#[test]
fn a_rust_verb_attribute_needs_the_import_of_its_framework() {
    let actix = "use actix_web::{get, HttpResponse};\n\n#[get(\"/x\")]\nasync fn handler() -> HttpResponse { todo!() }\n";
    assert_eq!(
        http_rows(Language::Rust, &[("a.rs", actix)]),
        ["actix GET /x handler"]
    );
    let wildcard = "use actix_web::*;\n\n#[get(\"/x\")]\nasync fn handler() {}\n";
    assert_eq!(
        http_rows(Language::Rust, &[("a.rs", wildcard)]),
        ["actix GET /x handler"]
    );
    let rocket = "use rocket::get;\n\n#[get(\"/x\")]\nfn handler() {}\n";
    assert_eq!(
        http_rows(Language::Rust, &[("a.rs", rocket)]),
        ["rocket GET /x handler"]
    );
}

#[test]
fn a_rocket_macro_import_of_the_crate_root_proves_a_verb_attribute() {
    let root = "#[macro_use]\nextern crate rocket;\n\nmod routes;\n";
    let module = "#[get(\"/x\")]\nfn handler() {}\n";
    assert_eq!(
        http_rows(
            Language::Rust,
            &[("src/main.rs", root), ("src/routes.rs", module)]
        ),
        ["rocket GET /x handler"]
    );
}

#[test]
fn a_local_python_path_function_is_not_a_django_route() {
    let source =
        "import django\n\ndef view():\n    pass\n\ndef path(pattern, handler):\n    pass\n\npath(\"/x\", view)\n";
    assert!(http_rows(Language::Python, &[("a.py", source)]).is_empty());
}

#[test]
fn a_django_path_needs_the_import_of_the_name() {
    let urls = "from django.urls import path\n\ndef view(request):\n    pass\n\nurlpatterns = [path(\"x/\", view)]\n";
    assert_eq!(
        http_rows(Language::Python, &[("urls.py", urls)]),
        ["django ANY /x/ view"]
    );
    let old = "from django.conf.urls import url\n\ndef view(request):\n    pass\n\nurlpatterns = [url(r\"^x/$\", view)]\n";
    assert_eq!(http_rows(Language::Python, &[("urls.py", old)]).len(), 1);
    let wildcard = "from django.urls import *\n\ndef view(request):\n    pass\n\nurlpatterns = [path(\"x/\", view)]\n";
    assert_eq!(
        http_rows(Language::Python, &[("urls.py", wildcard)]).len(),
        1
    );
}

#[test]
fn a_java_annotation_of_the_repository_is_not_a_spring_route() {
    let source = "@interface GetMapping {\n    String value();\n}\nclass C {\n    @GetMapping(\"/x\")\n    void handler() {}\n}\n";
    assert!(http_rows(Language::Java, &[("C.java", source)]).is_empty());
}

#[test]
fn a_spring_route_needs_the_import_of_the_annotation() {
    let named = "import org.springframework.web.bind.annotation.GetMapping;\nclass C {\n    @GetMapping(\"/x\")\n    void handler() {}\n}\n";
    assert_eq!(
        http_rows(Language::Java, &[("C.java", named)]),
        ["spring GET /x handler"]
    );
    let wildcard = "import org.springframework.web.bind.annotation.*;\nclass C {\n    @GetMapping(\"/x\")\n    void handler() {}\n}\n";
    assert_eq!(
        http_rows(Language::Java, &[("C.java", wildcard)]),
        ["spring GET /x handler"]
    );
}

// The limit of the guards of one entry.

fn csharp_with_guards(guards: usize, actions: usize) -> String {
    let mut source = String::from("using Microsoft.AspNetCore.Mvc;\n[");
    for place in 0..guards {
        source.push_str(if place == 0 {
            "Authorize"
        } else {
            ", Authorize"
        });
    }
    source.push_str("]\nclass CController {\n");
    for action in 0..actions {
        writeln!(
            source,
            "    [HttpGet(\"/r{action}\")] void A{action}() {{}}"
        )
        .unwrap();
    }
    source.push_str("}\n");
    source
}

fn chi_with_guards(guards: usize, routes: usize) -> String {
    let mut body = String::from("func routes() {\n\tr := chi.NewRouter()\n");
    for _ in 0..guards {
        body.push_str("\tr.Use(auth)\n");
    }
    for route in 0..routes {
        writeln!(body, "\tr.Get(\"/r{route}\", first)").unwrap();
    }
    body.push('}');
    go(CHI, &body)
}

fn rails_action_with_guards(guards: usize, routes: usize) -> (String, String) {
    let mut body = String::new();
    for route in 0..routes {
        writeln!(body, "  get \"/r{route}\", to: \"c#show\"").unwrap();
    }
    let mut controller = String::from("class CController\n");
    for guard in 0..guards {
        writeln!(controller, "  before_action :g{guard}").unwrap();
    }
    controller.push_str("  def show; end\nend\n");
    (draw(&body), controller)
}

fn rails_many_actions(guards: usize, actions: usize) -> (String, String) {
    let mut body = String::new();
    let mut methods = String::new();
    for action in 0..actions {
        writeln!(body, "  get \"/r{action}\", to: \"c#a{action}\"").unwrap();
        writeln!(methods, "  def a{action}; end").unwrap();
    }
    let mut controller = String::from("class CController\n");
    for guard in 0..guards {
        writeln!(controller, "  before_action :g{guard}").unwrap();
    }
    writeln!(controller, "  skip_before_action :g0, only: [:a0]").unwrap();
    controller.push_str(&methods);
    controller.push_str("end\n");
    (draw(&body), controller)
}

fn rails_nested_constraints(depth: usize, routes: usize) -> String {
    let mut body = String::new();
    for level in 0..depth {
        writeln!(body, "constraints G{level} do").unwrap();
    }
    for route in 0..routes {
        writeln!(body, "get \"/r{route}\", to: redirect(\"/x\")").unwrap();
    }
    for _ in 0..depth {
        body.push_str("end\n");
    }
    draw(&body)
}

#[test]
fn a_list_at_the_limit_stays_whole() {
    let source = chi_with_guards(MAX_GUARDS, 1);
    let found = entries(Language::Go, &[("main.go", &source)]);
    assert_eq!(found[0].guards.len(), MAX_GUARDS);
    assert!(found[0].guards_complete);
}

#[test]
fn a_go_list_past_the_limit_keeps_its_start_and_tells_why() {
    let source = chi_with_guards(MAX_GUARDS + 1, 1);
    let found = entries(Language::Go, &[("main.go", &source)]);
    assert_eq!(found[0].guards.len(), MAX_GUARDS);
    assert!(!found[0].guards_complete);
    assert_eq!(
        found[0].guards_unknown_reason,
        Some(GuardsUnknownReason::TooManyGuards)
    );
    assert_eq!(GuardsUnknownReason::TooManyGuards.name(), "too_many_guards");
}

#[test]
fn a_csharp_list_past_the_limit_tells_why() {
    let source = csharp_with_guards(MAX_GUARDS + 4, 2);
    let found = entries(Language::CSharp, &[("a.cs", &source)]);
    assert_eq!(found.len(), 2);
    for entry in &found {
        assert_eq!(entry.guards.len(), MAX_GUARDS);
        assert_eq!(
            entry.guards_unknown_reason,
            Some(GuardsUnknownReason::TooManyGuards)
        );
    }
}

#[test]
fn a_rails_action_past_the_limit_keeps_the_first_guards_in_order() {
    let (routes, controller) = rails_action_with_guards(MAX_GUARDS + 1, 1);
    let found = entries(
        Language::Ruby,
        &[
            ("config/routes.rb", &routes),
            ("app/controllers/c_controller.rb", &controller),
        ],
    );
    assert_eq!(found[0].guards.len(), MAX_GUARDS);
    assert_eq!(found[0].guards[0], "g0");
    assert_eq!(
        found[0].guards[MAX_GUARDS - 1],
        format!("g{}", MAX_GUARDS - 1)
    );
    assert_eq!(
        found[0].guards_unknown_reason,
        Some(GuardsUnknownReason::TooManyGuards)
    );
}

#[test]
fn a_listed_rails_action_past_the_limit_uses_the_order_of_rails() {
    let (routes, controller) = rails_many_actions(MAX_GUARDS + 2, 2);
    let found = entries(
        Language::Ruby,
        &[
            ("config/routes.rb", &routes),
            ("app/controllers/c_controller.rb", &controller),
        ],
    );
    let listed = found
        .iter()
        .find(|entry| {
            entry
                .route
                .as_ref()
                .is_some_and(|route| route.path_text() == "/r0")
        })
        .unwrap();
    assert_eq!(listed.guards[0], "g1", "the skip removes g0");
    assert_eq!(listed.guards.len(), MAX_GUARDS);
    assert_eq!(
        listed.guards_unknown_reason,
        Some(GuardsUnknownReason::TooManyGuards)
    );
}

#[test]
fn rails_constraints_past_the_limit_tell_why() {
    let routes = rails_nested_constraints(MAX_GUARDS + 1, 1);
    let found = entries(Language::Ruby, &[("config/routes.rb", &routes)]);
    assert_eq!(found[0].guards.len(), MAX_GUARDS);
    assert_eq!(found[0].guards[0], "G0");
    assert_eq!(
        found[0].guards_unknown_reason,
        Some(GuardsUnknownReason::TooManyGuards)
    );
}

// The cost of the search.

fn search_time(language: Language, file: &str, source: &str) -> std::time::Duration {
    entries_timed(language, &[(file, source)], false).1
}

#[test]
#[ignore = "timing: run in release"]
fn timing_nested_ruby_modules_in_a_routes_file_cost_linear_time() {
    // The index of the file costs memory and time that grow with the square of the depth
    // (issue #655). Thus the depth stays where the index takes less than about 1 GB, and only
    // the reading of the routes is timed, repeated to pass the floor of the measure.
    assert_scales_linearly("nested modules", 2_000, |depth| {
        let mut source = "module A\n".repeat(depth);
        source.push_str(&"end\n".repeat(depth));
        entries_timed_repeated(Language::Ruby, &[("config/routes.rb", &source)], false, 20).1
    });
}

#[test]
#[ignore = "timing: run in release"]
fn timing_many_routes_to_one_guarded_rails_action_cost_linear_time() {
    assert_scales_linearly("guarded action", 3_000, |size| {
        let (routes, controller) = rails_action_with_guards(size, size);
        entries_timed(
            Language::Ruby,
            &[
                ("config/routes.rb", &routes),
                ("app/controllers/c_controller.rb", &controller),
            ],
            false,
        )
        .1
    });
}

#[test]
#[ignore = "timing: run in release"]
fn timing_many_rails_actions_with_many_guards_cost_linear_time() {
    assert_scales_linearly("guarded actions", 3_000, |size| {
        let (routes, controller) = rails_many_actions(size, size);
        entries_timed(
            Language::Ruby,
            &[
                ("config/routes.rb", &routes),
                ("app/controllers/c_controller.rb", &controller),
            ],
            false,
        )
        .1
    });
}

#[test]
#[ignore = "timing: run in release"]
fn timing_routes_inside_many_rails_constraints_cost_linear_time() {
    assert_scales_linearly("nested constraints", 2_000, |size| {
        let routes = rails_nested_constraints(size, size);
        search_time(Language::Ruby, "config/routes.rb", &routes)
    });
}

#[test]
#[ignore = "timing: run in release"]
fn timing_many_rust_route_calls_cost_linear_time() {
    assert_scales_linearly("rust route calls", 40_000, |size| {
        let mut source = String::from("struct X;\nimpl X { fn route(&self) {} }\nfn f(x: &X) {\n");
        source.push_str(&"    x.route();\n".repeat(size));
        source.push_str("}\n");
        search_time(Language::Rust, "a.rs", &source)
    });
}

#[test]
#[ignore = "timing: run in release"]
fn timing_many_go_layers_and_routes_cost_linear_time() {
    assert_scales_linearly("go layers", 3_000, |size| {
        search_time(Language::Go, "main.go", &chi_with_guards(size, size))
    });
}

#[test]
#[ignore = "timing: run in release"]
fn timing_many_groups_under_a_router_with_many_layers_cost_linear_time() {
    assert_scales_linearly("go groups", 3_000, |size| {
        let mut body = String::from("func routes() {\n\tr := chi.NewRouter()\n");
        body.push_str(&"\tr.Use(auth)\n".repeat(size));
        for group in 0..size {
            writeln!(
                body,
                "\tr.Route(\"/g{group}\", func(s chi.Router) {{\n\t\ts.Get(\"/x\", first)\n\t}})"
            )
            .unwrap();
        }
        body.push('}');
        search_time(Language::Go, "main.go", &go(CHI, &body))
    });
}

#[test]
#[ignore = "timing: run in release"]
fn timing_many_csharp_actions_with_many_class_guards_cost_linear_time() {
    assert_scales_linearly("csharp guards", 3_000, |size| {
        search_time(Language::CSharp, "a.cs", &csharp_with_guards(size, size))
    });
}

#[test]
#[ignore = "timing: run in release"]
fn timing_many_java_methods_with_many_class_guards_cost_linear_time() {
    assert_scales_linearly("java guards", 3_000, |size| {
        let mut source = String::from("import org.springframework.web.bind.annotation.*;\n");
        source.push_str(&"@PreAuthorize(\"x\")\n".repeat(size));
        source.push_str("class C {\n");
        for method in 0..size {
            writeln!(
                source,
                "    @GetMapping(\"/r{method}\") void a{method}() {{}}"
            )
            .unwrap();
        }
        source.push_str("}\n");
        search_time(Language::Java, "C.java", &source)
    });
}

#[test]
#[ignore = "timing: run in release"]
fn timing_many_net_http_calls_with_many_imports_cost_linear_time() {
    assert_scales_linearly("go imports", 3_000, |size| {
        let mut source = String::from("package p\nimport (\n");
        for import in 0..size {
            writeln!(source, "\t_ \"example.test/m{import}\"").unwrap();
        }
        source.push_str(
            "\t\"net/http\"\n)\nfunc h(w http.ResponseWriter, r *http.Request) {}\nfunc f() {\n",
        );
        for route in 0..size {
            writeln!(source, "\thttp.HandleFunc(\"/r{route}\", h)").unwrap();
        }
        source.push_str("}\n");
        search_time(Language::Go, "a.go", &source)
    });
}

// The second review: forms of proof, and suppression across branches.

#[test]
fn a_next_verb_can_be_an_export_alias() {
    assert_eq!(
        http_rows(
            Language::TypeScript,
            &[(
                "app/x/route.ts",
                "function handler() {}\nexport { handler as GET };\n"
            )]
        ),
        ["next GET /x handler"]
    );
    assert_eq!(
        http_rows(
            Language::TypeScript,
            &[(
                "app/x/route.ts",
                "function GET() {}\nexport { GET as POST };\n"
            )]
        ),
        ["next POST /x GET"]
    );
}

#[test]
fn an_actix_verb_through_a_repository_re_export_is_a_route() {
    let found = http_rows(
        Language::Rust,
        &[
            ("src/lib.rs", "pub use actix_web::get;\nmod routes;\n"),
            (
                "src/routes.rs",
                "use crate::get;\n\n#[get(\"/x\")]\nasync fn handler() {}\n",
            ),
        ],
    );
    assert_eq!(found, ["actix GET /x handler"]);
}

#[test]
fn a_verb_through_a_re_export_of_another_crate_is_not_a_route() {
    let found = http_rows(
        Language::Rust,
        &[
            ("src/lib.rs", "pub use my_macros::get;\nmod routes;\n"),
            (
                "src/routes.rs",
                "use crate::get;\n\n#[get(\"/x\")]\nasync fn handler() {}\n",
            ),
        ],
    );
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_csharp_global_using_alias_of_another_file_proves_a_receiver() {
    let found = http_rows(
        Language::CSharp,
        &[
            (
                "GlobalUsings.cs",
                "global using Routes = Microsoft.AspNetCore.Routing.IEndpointRouteBuilder;\n",
            ),
            (
                "Api.cs",
                "static class Api {\n    static void Add(Routes routes) {\n        routes.MapGet(\"/x\", () => 1);\n    }\n}\n",
            ),
        ],
    );
    assert_eq!(found, ["aspnet GET /x -"]);
}

#[test]
fn a_csharp_global_using_of_asp_net_proves_a_receiver() {
    let found = http_rows(
        Language::CSharp,
        &[
            ("GlobalUsings.cs", "global using Microsoft.AspNetCore.Builder;\n"),
            (
                "Api.cs",
                "class Api {\n    void Add(object endpoints) {\n        endpoints.MapGet(\"/x\", () => 1);\n    }\n}\n",
            ),
        ],
    );
    assert_eq!(found, ["aspnet GET /x -"]);
}

#[test]
fn a_csharp_field_read_through_this_proves_a_receiver() {
    let field = "class Api {\n    private WebApplication app;\n    void H() {}\n    void Add() {\n        this.app.MapGet(\"/x\", H);\n    }\n}\n";
    assert_eq!(
        http_rows(Language::CSharp, &[("Api.cs", field)]),
        ["aspnet GET /x H"]
    );
    let property = "class Api {\n    private WebApplication App { get; }\n    void H() {}\n    void Add() {\n        this.App.MapGet(\"/x\", H);\n    }\n}\n";
    assert_eq!(
        http_rows(Language::CSharp, &[("Api.cs", property)]),
        ["aspnet GET /x H"]
    );
}

#[test]
fn a_csharp_type_must_match_a_whole_name() {
    let source = "class NotWebApplication {\n    public void MapGet(string path, System.Action handler) {}\n}\nclass C {\n    void H() {}\n    void F(NotWebApplication app) {\n        app.MapGet(\"/x\", H);\n    }\n}\n";
    let found = http_rows(Language::CSharp, &[("a.cs", source)]);
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_fully_qualified_spring_annotation_is_a_route() {
    let source = "@org.springframework.web.bind.annotation.RequestMapping(\"/api\")\nclass C {\n    @org.springframework.web.bind.annotation.GetMapping(\"/x\")\n    void handler() {}\n}\n";
    assert_eq!(
        http_rows(Language::Java, &[("C.java", source)]),
        ["spring GET /api/x handler"]
    );
}

#[test]
fn another_spring_import_does_not_prove_a_mapping() {
    let source = "import org.springframework.stereotype.Component;\n\n@interface GetMapping {\n    String value();\n}\n\nclass C {\n    @GetMapping(\"/x\")\n    void handler() {}\n}\n";
    let found = http_rows(Language::Java, &[("C.java", source)]);
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_mapping_of_the_file_hides_a_spring_wildcard_import() {
    let source = "import org.springframework.web.bind.annotation.*;\n\n@interface GetMapping {\n    String value();\n}\n\nclass C {\n    @GetMapping(\"/x\")\n    void handler() {}\n}\n";
    let found = http_rows(Language::Java, &[("C.java", source)]);
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_conditional_chi_route_does_not_hide_a_mounted_route() {
    assert_eq!(
        go_rows(
            CHI,
            "func routes(on bool) {\n\tsub := chi.NewRouter()\n\tsub.Get(\"/y\", first)\n\troot := chi.NewRouter()\n\troot.Mount(\"/api\", sub)\n\tif on {\n\t\troot.Get(\"/api/y\", second)\n\t}\n}"
        ),
        ["chi GET /api/y first", "chi GET /api/y second"]
    );
}

#[test]
fn a_mux_route_hides_a_later_route_of_its_branch() {
    assert_eq!(
        go_rows(
            MUX,
            "func routes(on bool) {\n\tr := mux.NewRouter()\n\tif on {\n\t\tr.HandleFunc(\"/x\", first)\n\t\tr.HandleFunc(\"/x\", second)\n\t}\n}"
        ),
        ["gorilla/mux ANY /x first"]
    );
}

#[test]
fn a_mux_route_of_a_branch_does_not_hide_a_route_of_the_other_branch() {
    assert_eq!(
        go_rows(
            MUX,
            "func routes(on bool) {\n\tr := mux.NewRouter()\n\tif on {\n\t\tr.HandleFunc(\"/x\", first)\n\t} else {\n\t\tr.HandleFunc(\"/x\", second)\n\t}\n}"
        ),
        ["gorilla/mux ANY /x first", "gorilla/mux ANY /x second"]
    );
}

#[test]
fn an_opaque_mux_route_of_a_branch_does_not_hide_the_other_branch() {
    assert_eq!(
        go_rows(
            MUX,
            "func routes(on bool, prefix string) {\n\tr := mux.NewRouter()\n\tif on {\n\t\tr.Path(prefix).HandlerFunc(first)\n\t} else {\n\t\tr.HandleFunc(\"/x\", second)\n\t}\n}"
        ),
        ["gorilla/mux ANY /x second"]
    );
}

#[test]
fn an_opaque_mux_route_still_hides_a_later_route_that_can_run_with_it() {
    assert!(go_rows(
        MUX,
        "func routes(prefix string) {\n\tr := mux.NewRouter()\n\tr.Path(prefix).HandlerFunc(first)\n\tr.HandleFunc(\"/x\", second)\n}"
    )
    .is_empty());
}

#[test]
fn net_http_siblings_of_another_method_do_not_cover_a_catch_all() {
    assert_eq!(
        go_rows(
            "",
            "func routes() {\n\tm := http.NewServeMux()\n\tm.HandleFunc(\"GET /x/{rest...}\", first)\n\tm.HandleFunc(\"POST /x/{$}\", second)\n\tm.HandleFunc(\"POST /x/{id}\", second)\n\tm.HandleFunc(\"POST /x/{id}/{tail...}\", second)\n}"
        ),
        [
            "net/http GET /x/{rest...} first",
            "net/http POST /x/{$} second",
            "net/http POST /x/{id} second",
            "net/http POST /x/{id}/{tail...} second",
        ]
    );
}

#[test]
fn net_http_siblings_in_a_branch_do_not_cover_a_catch_all() {
    let found = go_rows(
        "",
        "func routes(on bool) {\n\tm := http.NewServeMux()\n\tm.HandleFunc(\"/x/{rest...}\", first)\n\tif on {\n\t\tm.HandleFunc(\"/x/{$}\", second)\n\t\tm.HandleFunc(\"/x/{id}\", second)\n\t\tm.HandleFunc(\"/x/{id}/{tail...}\", second)\n\t}\n}",
    );
    assert!(
        found.contains(&"net/http ANY /x/{rest...} first".to_string()),
        "{found:?}"
    );
}

#[test]
fn net_http_siblings_without_a_method_cover_a_catch_all_of_a_method() {
    let found = go_rows(
        "",
        "func routes() {\n\tm := http.NewServeMux()\n\tm.HandleFunc(\"GET /x/{rest...}\", first)\n\tm.HandleFunc(\"/x/{$}\", second)\n\tm.HandleFunc(\"/x/{id}\", second)\n\tm.HandleFunc(\"/x/{id}/{tail...}\", second)\n}",
    );
    assert!(
        !found.iter().any(|row| row.contains("{rest...}")),
        "{found:?}"
    );
}

#[test]
fn a_django_import_that_the_file_binds_again_is_no_proof() {
    let assigned = "from django.urls import path\n\ndef fake(pattern, handler):\n    return None\n\ndef view(request):\n    pass\n\npath = fake\nurlpatterns = [path(\"x/\", view)]\n";
    assert!(http_rows(Language::Python, &[("urls.py", assigned)]).is_empty());
    let defined = "from django.urls import path\n\ndef path(pattern, handler):\n    return None\n\ndef view(request):\n    pass\n\nurlpatterns = [path(\"x/\", view)]\n";
    assert!(http_rows(Language::Python, &[("urls.py", defined)]).is_empty());
}

#[test]
fn a_local_variable_of_a_function_does_not_rebind_a_django_import() {
    let source = "from django.urls import path\n\ndef view(request):\n    path = request.path\n    return path\n\nurlpatterns = [path(\"x/\", view)]\n";
    assert_eq!(http_rows(Language::Python, &[("urls.py", source)]).len(), 1);
}

#[test]
fn a_placeholder_at_the_limit_does_not_make_a_longer_list() {
    let mut body = String::from(
        "func routes(all []func(http.Handler) http.Handler) {\n\tr := chi.NewRouter()\n",
    );
    body.push_str(&"\tr.Use(auth)\n".repeat(MAX_GUARDS));
    body.push_str("\tr.Use(all[0])\n\tr.Get(\"/x\", first)\n}");
    let entry = only_go_entry(CHI, &body);
    assert_eq!(entry.guards.len(), MAX_GUARDS);
    assert!(!entry.guards_complete);
    assert_eq!(
        entry.guards_unknown_reason,
        Some(GuardsUnknownReason::TooManyGuards)
    );
}

#[test]
fn a_destructuring_assignment_makes_a_constraint_local_unknown() {
    let entry = only_rails_entry(
        "  gate = {}\n  gate, unused = [RouteGate.new, nil]\n  get \"/x\", to: redirect(\"/y\"), constraints: gate",
    );
    assert!(!entry.guards_complete);
    assert_eq!(
        entry.guards_unknown_reason,
        Some(GuardsUnknownReason::UnreadMiddleware)
    );
    let only = only_rails_entry(
        "  gate, unused = [{}, nil]\n  get \"/x\", to: redirect(\"/y\"), constraints: gate",
    );
    assert!(!only.guards_complete);
}

#[test]
#[ignore = "timing: run in release"]
fn timing_many_django_routes_with_many_imports_cost_linear_time() {
    assert_scales_linearly("django proof", 6_000, |size| {
        let mut source = String::new();
        for import in 0..size {
            writeln!(source, "import m{import}").unwrap();
        }
        source.push_str(
            "from django.urls import path\n\ndef view(request):\n    pass\n\nurlpatterns = [\n",
        );
        for route in 0..size {
            writeln!(source, "    path(\"r{route}/\", view),").unwrap();
        }
        source.push_str("]\n");
        search_time(Language::Python, "urls.py", &source)
    });
}

#[test]
#[ignore = "timing: run in release"]
fn timing_many_rust_verbs_with_many_imports_cost_linear_time() {
    assert_scales_linearly("rust proof", 30_000, |size| {
        let mut source = String::from("use actix_web::*;\n");
        for import in 0..size {
            writeln!(source, "use m{import}::item{import};").unwrap();
        }
        for route in 0..size {
            writeln!(source, "#[get(\"/r{route}\")]\nasync fn h{route}() {{}}").unwrap();
        }
        search_time(Language::Rust, "a.rs", &source)
    });
}

// The third review.

#[test]
fn a_next_function_exported_by_name_and_alias_keeps_both_routes() {
    assert_eq!(
        http_rows(
            Language::TypeScript,
            &[(
                "app/x/route.ts",
                "function GET() {}\nexport { GET, GET as POST };\n"
            )]
        ),
        ["next GET /x GET", "next POST /x GET"]
    );
}

#[test]
fn a_global_alias_must_name_the_namespace_of_asp_net() {
    let found = http_rows(
        Language::CSharp,
        &[
            ("GlobalUsings.cs", "global using Routes = Acme.WebApplication;\n"),
            (
                "Api.cs",
                "class C {\n    void Handler() {}\n    void Add(Routes routes) {\n        routes.MapGet(\"/x\", Handler);\n    }\n}\n",
            ),
        ],
    );
    assert!(found.is_empty(), "{found:?}");
    let qualified = http_rows(
        Language::CSharp,
        &[
            (
                "GlobalUsings.cs",
                "global using Routes = global::Microsoft.AspNetCore.Routing.IEndpointRouteBuilder;\n",
            ),
            (
                "Api.cs",
                "class C {\n    void Handler() {}\n    void Add(Routes routes) {\n        routes.MapGet(\"/x\", Handler);\n    }\n}\n",
            ),
        ],
    );
    assert_eq!(qualified, ["aspnet GET /x Handler"]);
}

/// The rows of C# files in a repository with `.csproj` files in the named directories.
fn csharp_project_rows(files: &[(&str, &str)], projects: &[&str]) -> Vec<String> {
    use crate::index::build::CodeIndex;
    use crate::parser::Parser;
    use std::path::{Path, PathBuf};
    let read = |path: &Path| {
        files
            .iter()
            .find(|(name, _)| Path::new(name) == path)
            .map(|(_, text)| text.as_bytes().to_vec())
            .ok_or_else(|| crate::core::Error::git("no such file".to_string()))
    };
    let list = |directory: &Path| -> Vec<PathBuf> {
        let name = directory.to_string_lossy();
        let name = name.trim_start_matches("./").trim_end_matches('/');
        let name = if name == "." { "" } else { name };
        if projects.contains(&name) {
            vec![directory.join("App.csproj")]
        } else {
            Vec::new()
        }
    };
    let paths: Vec<PathBuf> = files.iter().map(|(name, _)| PathBuf::from(name)).collect();
    let index = CodeIndex::build(Path::new("."), &paths, &read, &list);
    let parsed: Vec<_> = index
        .files
        .iter()
        .map(|file| {
            let text = files.iter().find(|(name, _)| *name == file.file).unwrap().1;
            Parser::new()
                .parse(text.as_bytes(), Language::CSharp, Path::new(&file.file))
                .unwrap()
        })
        .collect();
    let mut rows: Vec<String> = super::find_entry_points(&parsed, &index.files)
        .iter()
        .filter(|entry| entry.kind == EntryKind::HttpHandler)
        .map(row)
        .collect();
    rows.sort();
    rows
}

const GLOBAL_USING: &str = "global using Microsoft.AspNetCore.Builder;\n";
const FAKE_ROUTES: &str = "class Fake {\n    public void MapGet(string path, System.Action handler) {}\n}\nclass Api {\n    void Handler() {}\n    void Add(Fake app) {\n        app.MapGet(\"/x\", Handler);\n    }\n}\n";

#[test]
fn a_global_using_does_not_reach_another_project() {
    let found = csharp_project_rows(
        &[
            ("A/GlobalUsings.cs", GLOBAL_USING),
            ("B/Api.cs", FAKE_ROUTES),
        ],
        &["A", "B"],
    );
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_global_using_reaches_the_files_of_its_project() {
    let found = csharp_project_rows(
        &[
            ("A/GlobalUsings.cs", GLOBAL_USING),
            ("A/Deep/Api.cs", FAKE_ROUTES),
        ],
        &["A"],
    );
    assert_eq!(found, ["aspnet GET /x Handler"]);
}

#[test]
fn a_nested_project_has_its_own_global_usings() {
    let found = csharp_project_rows(
        &[
            ("A/GlobalUsings.cs", GLOBAL_USING),
            ("A/B/Api.cs", FAKE_ROUTES),
        ],
        &["A", "A/B"],
    );
    assert!(found.is_empty(), "{found:?}");
}

#[test]
fn a_repository_with_no_project_file_is_one_project() {
    let found = csharp_project_rows(
        &[
            ("A/GlobalUsings.cs", GLOBAL_USING),
            ("B/Api.cs", FAKE_ROUTES),
        ],
        &[],
    );
    assert_eq!(found, ["aspnet GET /x Handler"]);
}

#[test]
fn a_csharp_field_through_this_with_spaces_proves_a_receiver() {
    let source = "class Api {\n    Microsoft.AspNetCore.Builder.WebApplication app;\n    void Handler() {}\n    void Add() {\n        this . app.MapGet(\"/x\", Handler);\n    }\n}\n";
    assert_eq!(
        http_rows(Language::CSharp, &[("Api.cs", source)]),
        ["aspnet GET /x Handler"]
    );
    let group = "class Api {\n    WebApplication app;\n    void Handler() {}\n    void Add() {\n        var api = this . app.MapGroup(\"/g\");\n        api.MapGet(\"/x\", Handler);\n    }\n}\n";
    assert_eq!(
        http_rows(Language::CSharp, &[("Api.cs", group)]),
        ["aspnet GET /x Handler"]
    );
}

#[test]
fn a_class_mapping_of_another_package_gives_no_prefix() {
    let source = "@com.example.RequestMapping(\"/wrong\")\nclass C {\n    @org.springframework.web.bind.annotation.GetMapping(\"/x\")\n    void handler() {}\n}\n";
    assert_eq!(
        http_rows(Language::Java, &[("C.java", source)]),
        ["spring GET /x handler"]
    );
    let imported = "import com.example.RequestMapping;\nimport org.springframework.web.bind.annotation.GetMapping;\n\n@RequestMapping(\"/wrong\")\nclass C {\n    @GetMapping(\"/x\")\n    void handler() {}\n}\n";
    assert_eq!(
        http_rows(Language::Java, &[("C.java", imported)]),
        ["spring GET /x handler"]
    );
}

#[test]
fn each_python_binding_form_hides_a_django_import() {
    const HEAD: &str = "from django.urls import path\n\ndef view(request):\n    pass\n\n";
    const ROUTES: &str = "urlpatterns = [path(\"x/\", view)]\n";
    let forms = [
        "with open_gate() as path:\n    pass\n",
        "try:\n    pass\nexcept ValueError as path:\n    pass\n",
        "import other as path\n",
        "from other import thing as path\n",
        "class path:\n    pass\n",
        "def rebind():\n    global path\n    path = None\n",
        "for path in []:\n    pass\n",
        "path, other = (1, 2)\n",
        "(path := 1)\n",
        "match 1:\n    case path:\n        pass\n",
    ];
    for form in forms {
        let source = format!("{HEAD}{form}{ROUTES}");
        let found = http_rows(Language::Python, &[("urls.py", &source)]);
        assert!(found.is_empty(), "{form}: {found:?}");
    }
}

#[test]
fn a_local_binding_of_a_function_or_class_keeps_a_django_import() {
    const HEAD: &str = "from django.urls import path\n\ndef view(request):\n    pass\n\n";
    const ROUTES: &str = "urlpatterns = [path(\"x/\", view)]\n";
    let forms = [
        "def local():\n    with open_gate() as path:\n        pass\n",
        "class Holder:\n    path = 1\n",
        "values = [path for path in []]\n",
    ];
    for form in forms {
        let source = format!("{HEAD}{form}{ROUTES}");
        let found = http_rows(Language::Python, &[("urls.py", &source)]);
        assert_eq!(found.len(), 1, "{form}: {found:?}");
    }
}

const CHI_MOUNT: &str =
    "sub := chi.NewRouter()\n\t\tsub.Get(\"/y\", first)\n\t\troot.Mount(\"/api\", sub)\n";
const CHI_ROUTE: &str = "root.Get(\"/api/y\", second)\n";

fn chi_mount_rows(body: &str) -> Vec<String> {
    go_rows(
        CHI,
        &format!("func routes(on, off bool) {{\n\troot := chi.NewRouter()\n{body}\n}}"),
    )
}

#[test]
fn a_chi_route_in_the_branch_of_a_mount_replaces_it() {
    assert_eq!(
        chi_mount_rows(&format!("\tif on {{\n\t\t{CHI_MOUNT}\t\t{CHI_ROUTE}\t}}")),
        ["chi GET /api/y second"]
    );
}

#[test]
fn a_chi_route_in_an_outer_branch_replaces_a_mount_in_an_inner_branch() {
    assert_eq!(
        chi_mount_rows(&format!(
            "\tif on {{\n\t\tif off {{\n\t\t{CHI_MOUNT}\t\t}}\n\t\t{CHI_ROUTE}\t}}"
        )),
        ["chi GET /api/y second"]
    );
}

#[test]
fn a_chi_route_in_an_inner_branch_does_not_replace_a_mount() {
    assert_eq!(
        chi_mount_rows(&format!(
            "\tif on {{\n\t\t{CHI_MOUNT}\t\tif off {{\n\t\t\t{CHI_ROUTE}\t\t}}\n\t}}"
        )),
        ["chi GET /api/y first", "chi GET /api/y second"]
    );
}

#[test]
fn a_chi_route_in_a_sibling_branch_does_not_replace_a_mount() {
    assert_eq!(
        chi_mount_rows(&format!(
            "\tif on {{\n\t\t{CHI_MOUNT}\t}} else {{\n\t\t{CHI_ROUTE}\t}}"
        )),
        ["chi GET /api/y first", "chi GET /api/y second"]
    );
}

#[test]
fn a_later_chi_route_in_an_outer_branch_replaces_a_route_in_an_inner_branch() {
    assert_eq!(
        go_rows(
            CHI,
            "func routes(on, off bool) {\n\tr := chi.NewRouter()\n\tif on {\n\t\tif off {\n\t\t\tr.Get(\"/x\", first)\n\t\t} else {\n\t\t\tr.Get(\"/x\", third)\n\t\t}\n\t\tr.Get(\"/x\", second)\n\t}\n}"
        ),
        ["chi GET /x second"]
    );
}

#[test]
fn an_earlier_mux_route_of_an_outer_branch_hides_a_nested_route() {
    assert_eq!(
        go_rows(
            MUX,
            "func routes(on, off bool) {\n\tr := mux.NewRouter()\n\tif on {\n\t\tr.HandleFunc(\"/x\", first)\n\t\tif off {\n\t\t\tr.HandleFunc(\"/x\", second)\n\t\t}\n\t}\n}"
        ),
        ["gorilla/mux ANY /x first"]
    );
}

#[test]
fn an_earlier_mux_route_of_a_nested_branch_does_not_hide_an_outer_route() {
    assert_eq!(
        go_rows(
            MUX,
            "func routes(on, off bool) {\n\tr := mux.NewRouter()\n\tif on {\n\t\tif off {\n\t\t\tr.HandleFunc(\"/x\", first)\n\t\t}\n\t\tr.HandleFunc(\"/x\", second)\n\t}\n}"
        ),
        ["gorilla/mux ANY /x first", "gorilla/mux ANY /x second"]
    );
}

#[test]
fn a_mux_route_in_a_sibling_of_a_nested_branch_stays() {
    assert_eq!(
        go_rows(
            MUX,
            "func routes(on, off bool) {\n\tr := mux.NewRouter()\n\tif on {\n\t\tif off {\n\t\t\tr.HandleFunc(\"/x\", first)\n\t\t} else {\n\t\t\tr.HandleFunc(\"/x\", second)\n\t\t}\n\t}\n}"
        ),
        ["gorilla/mux ANY /x first", "gorilla/mux ANY /x second"]
    );
}

const NET_SIBLINGS: &str = "m.HandleFunc(\"/x/{$}\", second)\n\tm.HandleFunc(\"/x/{id}\", second)\n\tm.HandleFunc(\"/x/{id}/{tail...}\", second)\n";
const NET_CATCH_ALL: &str = "m.HandleFunc(\"/x/{rest...}\", first)\n";

fn net_rows(body: &str) -> Vec<String> {
    go_rows(
        "",
        &format!("func routes(on, off bool) {{\n\tm := http.NewServeMux()\n{body}\n}}"),
    )
}

fn has_catch_all(rows: &[String]) -> bool {
    rows.iter().any(|row| row.contains("{rest...}"))
}

#[test]
fn net_http_siblings_in_the_branch_of_a_catch_all_cover_it() {
    let rows = net_rows(&format!(
        "\tif on {{\n\t{NET_CATCH_ALL}\t{NET_SIBLINGS}\t}}"
    ));
    assert!(!has_catch_all(&rows), "{rows:?}");
}

#[test]
fn net_http_siblings_in_an_outer_branch_cover_a_nested_catch_all() {
    let rows = net_rows(&format!(
        "\tif on {{\n\t{NET_SIBLINGS}\tif off {{\n\t{NET_CATCH_ALL}\t}}\n\t}}"
    ));
    assert!(!has_catch_all(&rows), "{rows:?}");
}

#[test]
fn net_http_siblings_in_a_nested_branch_do_not_cover_an_outer_catch_all() {
    let rows = net_rows(&format!(
        "\tif on {{\n\t{NET_CATCH_ALL}\tif off {{\n\t{NET_SIBLINGS}\t}}\n\t}}"
    ));
    assert!(has_catch_all(&rows), "{rows:?}");
}

#[test]
fn net_http_siblings_in_a_sibling_branch_do_not_cover_a_catch_all() {
    let rows = net_rows(&format!(
        "\tif on {{\n\t{NET_CATCH_ALL}\t}} else {{\n\t{NET_SIBLINGS}\t}}"
    ));
    assert!(has_catch_all(&rows), "{rows:?}");
}

#[test]
#[ignore = "timing: run in release"]
fn timing_many_nested_branches_with_chi_mounts_cost_linear_time() {
    assert_scales_linearly("branch depth", 1_500, |size| {
        let mut body = String::from("func routes(on bool) {\n\troot := chi.NewRouter()\n");
        for level in 0..size {
            writeln!(
                body,
                "if on {{\nsub{level} := chi.NewRouter()\nsub{level}.Get(\"/y\", first)\nroot.Mount(\"/m{level}\", sub{level})\nroot.Get(\"/r{level}\", second)"
            )
            .unwrap();
        }
        body.push_str(&"}\n".repeat(size));
        body.push('}');
        search_time(Language::Go, "main.go", &go(CHI, &body))
    });
}

#[test]
#[ignore = "timing: run in release"]
fn timing_many_nested_branches_with_mux_routes_cost_linear_time() {
    assert_scales_linearly("mux branch depth", 1_500, |size| {
        let mut body = String::from("func routes(on bool) {\n\tr := mux.NewRouter()\n");
        for level in 0..size {
            writeln!(body, "if on {{\nr.HandleFunc(\"/r{level}\", first)").unwrap();
        }
        body.push_str(&"}\n".repeat(size));
        body.push('}');
        search_time(Language::Go, "main.go", &go(MUX, &body))
    });
}

#[test]
#[ignore = "timing: run in release"]
fn timing_many_net_http_catch_alls_in_nested_branches_cost_linear_time() {
    assert_scales_linearly("net/http branch depth", 1_500, |size| {
        let mut body = String::from("func routes(on bool) {\n\tm := http.NewServeMux()\n");
        for level in 0..size {
            writeln!(
                body,
                "if on {{\nm.HandleFunc(\"/p{level}/{{rest...}}\", first)\nm.HandleFunc(\"/p{level}/{{$}}\", second)\nm.HandleFunc(\"/p{level}/{{id}}\", second)"
            )
            .unwrap();
        }
        body.push_str(&"}\n".repeat(size));
        body.push('}');
        search_time(Language::Go, "main.go", &go("", &body))
    });
}

#[test]
#[ignore = "timing: run in release"]
fn timing_many_csharp_projects_with_global_usings_cost_linear_time() {
    assert_scales_linearly("csharp projects", 1_500, |size| {
        let names: Vec<(String, String)> = (0..size)
            .map(|project| {
                (
                    format!("p{project}/Api.cs"),
                    "global using Routes = Acme.Other;\nclass Api {\n    void H() {}\n    void Add(object app) {\n        app.MapGet(\"/x\", H);\n    }\n}\n"
                        .to_string(),
                )
            })
            .collect();
        let files: Vec<(&str, &str)> = names
            .iter()
            .map(|(name, text)| (name.as_str(), text.as_str()))
            .collect();
        entries_timed(Language::CSharp, &files, false).1
    });
}

/// The documentation states this: controller attributes need no proof of the framework.
#[test]
fn a_csharp_controller_attribute_is_matched_by_its_name() {
    let source = "class HttpGetAttribute : System.Attribute {\n    public HttpGetAttribute(string path) {}\n}\n\nclass C {\n    [HttpGet(\"/x\")]\n    void Handler() {}\n}\n";
    assert_eq!(
        http_rows(Language::CSharp, &[("a.cs", source)]),
        ["aspnet GET /x Handler"]
    );
}

/// The documentation states this limit of the search through `pub use`.
#[test]
fn a_re_export_chain_past_the_limit_gives_no_route() {
    let chain = |length: usize| -> Vec<(String, String)> {
        let mut files = vec![(
            "src/routes.rs".to_string(),
            "use crate::m0::get;\n\n#[get(\"/x\")]\nasync fn handler() {}\n".to_string(),
        )];
        let mut root = String::from("mod routes;\n");
        for level in 0..length {
            writeln!(root, "mod m{level};").unwrap();
            let text = if level + 1 == length {
                "pub use actix_web::get;\n".to_string()
            } else {
                format!("pub use crate::m{}::get;\n", level + 1)
            };
            files.push((format!("src/m{level}.rs"), text));
        }
        files.push(("src/lib.rs".to_string(), root));
        files
    };
    let rows = |length: usize| {
        let owned = chain(length);
        let files: Vec<(&str, &str)> = owned
            .iter()
            .map(|(name, text)| (name.as_str(), text.as_str()))
            .collect();
        http_rows(Language::Rust, &files)
    };
    assert_eq!(rows(31), ["actix GET /x handler"]);
    assert!(rows(32).is_empty());
}

#[test]
fn a_mux_route_stays_hidden_after_a_helper_runs_between_the_routes() {
    assert_eq!(
        go_rows(
            MUX,
            "var r = mux.NewRouter()\n\nfunc helper() {\n\tr.HandleFunc(\"/h\", third)\n}\n\nfunc routes(on bool) {\n\tif on {\n\t\tr.HandleFunc(\"/x\", first)\n\t\thelper()\n\t\tr.HandleFunc(\"/x\", second)\n\t}\n}"
        ),
        ["gorilla/mux ANY /h third", "gorilla/mux ANY /x first"]
    );
}

// The fourth review.

fn assert_conditional_guard(entry: &EntryPoint) {
    assert_eq!(entry.guards, ["auth"]);
    assert!(!entry.guards_complete);
    assert_eq!(
        entry.guards_unknown_reason,
        Some(GuardsUnknownReason::ConditionalMiddleware)
    );
}

const CHI_GUARD_HELPER: &str = "func helper() chi.Router {\n\tr.Use(auth)\n\treturn r\n}";
const CHI_PLAIN_GUARD_HELPER: &str = "func helper() {\n\tr.Use(auth)\n}";

#[test]
fn a_guard_of_a_helper_called_in_a_branch_is_conditional() {
    for helper in [CHI_GUARD_HELPER, CHI_PLAIN_GUARD_HELPER] {
        let call = if helper == CHI_GUARD_HELPER {
            "_ = helper()"
        } else {
            "helper()"
        };
        let entry = only_go_entry(
            CHI,
            &format!(
                "var r = chi.NewRouter()\n\nfunc routes(on bool) {{\n\tif on {{\n\t\t{call}\n\t}}\n\tr.Get(\"/x\", first)\n}}\n\n{helper}"
            ),
        );
        assert_conditional_guard(&entry);
    }
}

#[test]
fn a_guard_of_a_helper_declared_first_and_called_in_a_branch_is_conditional() {
    let entry = only_go_entry(
        CHI,
        &format!(
            "var r = chi.NewRouter()\n\n{CHI_PLAIN_GUARD_HELPER}\n\nfunc routes(on bool) {{\n\tif on {{\n\t\thelper()\n\t}}\n\tr.Get(\"/x\", first)\n}}"
        ),
    );
    assert_conditional_guard(&entry);
}

#[test]
fn a_guard_of_a_helper_called_in_and_out_of_a_branch_is_not_proved() {
    let entry = only_go_entry(
        CHI,
        &format!(
            "var r = chi.NewRouter()\n\nfunc routes(on bool) {{\n\tif on {{\n\t\thelper()\n\t}}\n\thelper()\n\tr.Get(\"/x\", first)\n}}\n\n{CHI_PLAIN_GUARD_HELPER}"
        ),
    );
    assert_conditional_guard(&entry);
}

#[test]
fn a_guard_of_a_helper_that_always_runs_stays_complete() {
    for body in [
        format!("var r = chi.NewRouter()\n\nfunc routes() {{\n\thelper()\n\tr.Get(\"/x\", first)\n}}\n\n{CHI_PLAIN_GUARD_HELPER}"),
        format!("var r = chi.NewRouter()\n\nfunc routes() {{\n\touter()\n\tr.Get(\"/x\", first)\n}}\n\nfunc outer() {{\n\thelper()\n}}\n\n{CHI_PLAIN_GUARD_HELPER}"),    ] {
        let entry = only_go_entry(CHI, &body);
        assert_eq!(entry.guards, ["auth"]);
        assert!(entry.guards_complete, "{body}");
    }
}

#[test]
fn a_guard_of_mutually_recursive_helpers_is_not_proved() {
    let entry = only_go_entry(
        CHI,
        "var r = chi.NewRouter()\n\nfunc routes(on bool) {\n\tif on {\n\t\tone()\n\t}\n\tr.Get(\"/x\", first)\n}\n\nfunc one() {\n\ttwo()\n}\n\nfunc two() {\n\tr.Use(auth)\n\tone()\n}",
    );
    assert_conditional_guard(&entry);
}

#[test]
fn a_chi_route_of_a_helper_called_in_a_branch_does_not_replace_a_route() {
    assert_eq!(
        go_rows(
            CHI,
            "var r = chi.NewRouter()\n\nfunc routes(on bool) {\n\tr.Get(\"/x\", first)\n\tif on {\n\t\thelper()\n\t}\n}\n\nfunc helper() {\n\tr.Get(\"/x\", second)\n}"
        ),
        ["chi GET /x first", "chi GET /x second"]
    );
}

/// The walk reads `helper` where the file declares it, not at its call, so the order of the two
/// routes is not known. Omen keeps both, where only `second` serves.
#[test]
fn a_chi_route_of_another_function_replaces_no_route() {
    assert_eq!(
        go_rows(
            CHI,
            "var r = chi.NewRouter()\n\nfunc routes() {\n\tr.Get(\"/x\", first)\n\thelper()\n}\n\nfunc helper() {\n\tr.Get(\"/x\", second)\n}"
        ),
        ["chi GET /x first", "chi GET /x second"]
    );
}

#[test]
fn a_chi_route_of_a_helper_called_in_and_out_of_a_branch_keeps_the_route() {
    assert_eq!(
        go_rows(
            CHI,
            "var r = chi.NewRouter()\n\nfunc routes(on bool) {\n\tr.Get(\"/x\", first)\n\tif on {\n\t\thelper()\n\t}\n\thelper()\n}\n\nfunc helper() {\n\tr.Get(\"/x\", second)\n}"
        ),
        ["chi GET /x first", "chi GET /x second"]
    );
}

#[test]
fn a_mux_route_of_a_helper_called_in_a_branch_does_not_hide_a_route() {
    assert_eq!(
        go_rows(
            MUX,
            "var r = mux.NewRouter()\n\nfunc helper() {\n\tr.HandleFunc(\"/x\", first)\n}\n\nfunc routes(on bool) {\n\tif on {\n\t\thelper()\n\t}\n\tr.HandleFunc(\"/x\", second)\n}"
        ),
        ["gorilla/mux ANY /x first", "gorilla/mux ANY /x second"]
    );
}

/// The walk reads `helper` where the file declares it, so the order of the two routes is not
/// known, and both stay.
#[test]
fn a_mux_route_of_another_function_hides_no_route() {
    assert_eq!(
        go_rows(
            MUX,
            "var r = mux.NewRouter()\n\nfunc helper() {\n\tr.HandleFunc(\"/x\", first)\n}\n\nfunc routes() {\n\thelper()\n\tr.HandleFunc(\"/x\", second)\n}"
        ),
        ["gorilla/mux ANY /x first", "gorilla/mux ANY /x second"]
    );
}

#[test]
fn a_mux_route_of_a_helper_called_in_and_out_of_a_branch_does_not_hide_a_route() {
    assert_eq!(
        go_rows(
            MUX,
            "var r = mux.NewRouter()\n\nfunc helper() {\n\tr.HandleFunc(\"/x\", first)\n}\n\nfunc routes(on bool) {\n\tif on {\n\t\thelper()\n\t}\n\thelper()\n\tr.HandleFunc(\"/x\", second)\n}"
        ),
        ["gorilla/mux ANY /x first", "gorilla/mux ANY /x second"]
    );
}

#[test]
fn net_http_siblings_in_a_helper_called_in_a_branch_do_not_cover_a_catch_all() {
    let rows = go_rows(
        "",
        &format!(
            "var m = http.NewServeMux()\n\nfunc routes(on bool) {{\n\t{NET_CATCH_ALL}\tif on {{\n\t\thelper()\n\t}}\n}}\n\nfunc helper() {{\n\t{NET_SIBLINGS}}}"
        ),
    );
    assert!(has_catch_all(&rows), "{rows:?}");
}

#[test]
fn net_http_siblings_in_a_helper_called_in_and_out_of_a_branch_do_not_cover_a_catch_all() {
    let rows = go_rows(
        "",
        &format!(
            "var m = http.NewServeMux()\n\nfunc routes(on bool) {{\n\t{NET_CATCH_ALL}\tif on {{\n\t\thelper()\n\t}}\n\thelper()\n}}\n\nfunc helper() {{\n\t{NET_SIBLINGS}}}"
        ),
    );
    assert!(has_catch_all(&rows), "{rows:?}");
}

#[test]
#[ignore = "timing: run in release"]
fn timing_many_helpers_called_in_branches_cost_linear_time() {
    assert_scales_linearly("helpers in branches", 1_500, |size| {
        let mut body = String::from("var r = chi.NewRouter()\n\nfunc routes(on bool) {\n");
        for helper in 0..size {
            writeln!(body, "if on {{\nh{helper}()\n}}").unwrap();
        }
        body.push_str("}\n");
        for helper in 0..size {
            let next = if helper + 1 < size {
                format!("if on {{\nh{}()\n}}\n", helper + 1)
            } else {
                String::new()
            };
            writeln!(
                body,
                "func h{helper}() {{\nvar on bool\n{next}r.Use(auth)\nr.Get(\"/r{helper}\", first)\n}}"
            )
            .unwrap();
        }
        search_time(Language::Go, "main.go", &go(CHI, &body))
    });
}

const DJANGO_HEAD: &str = "from django.urls import path\n\ndef view(request):\n    pass\n\n";
const DJANGO_ROUTES: &str = "urlpatterns = [path(\"x/\", view)]\n";

fn django_rows(form: &str) -> Vec<String> {
    let source = format!("{DJANGO_HEAD}{form}{DJANGO_ROUTES}");
    http_rows(Language::Python, &[("urls.py", &source)])
}

#[test]
fn a_global_statement_with_no_assignment_keeps_a_django_import() {
    for form in [
        "def configure():\n    global path\n",
        "def configure():\n    global path\n    print(path)\n",
        "def configure():\n    global other\n    path = 1\n",
        "def configure():\n    global path\n    def inner():\n        path = 1\n",
    ] {
        assert_eq!(django_rows(form).len(), 1, "{form}");
    }
}

#[test]
fn each_binding_form_under_a_global_statement_hides_a_django_import() {
    for form in [
        "def configure():\n    global path\n    path = 1\n",
        "def configure():\n    global path\n    for path in []:\n        pass\n",
        "def configure():\n    global path\n    with gate() as path:\n        pass\n",
        "def configure():\n    global path\n    import other as path\n",
        "def configure():\n    global path\n    from other import path\n",
        "def configure():\n    global path\n    def path():\n        pass\n",
        "def configure():\n    global path\n    (path := 1)\n",
        "def configure():\n    global path\n    [(path := 1) for _ in []]\n",
        "class Holder:\n    global path\n    path = 1\n",
        "def outer():\n    def inner():\n        global path\n        path = 1\n",
    ] {
        let found = django_rows(form);
        assert!(found.is_empty(), "{form}: {found:?}");
    }
}

#[test]
fn a_walrus_in_a_comprehension_binds_in_the_containing_scope() {
    for form in [
        "[(path := fake) for _ in [0]]\n",
        "{(path := fake) for _ in [0]}\n",
        "{0: (path := fake) for _ in [0]}\n",
        "list((path := fake) for _ in [0])\n",
        "[[(path := fake) for _ in [0]] for _ in [0]]\n",
    ] {
        let found = django_rows(form);
        assert!(found.is_empty(), "{form}: {found:?}");
    }
    for form in [
        "def local():\n    [(path := fake) for _ in [0]]\n",
        "values = [path for path in [0]]\n",
        "check = lambda: (path := 1)\n",
    ] {
        assert_eq!(django_rows(form).len(), 1, "{form}");
    }
}

#[test]
fn a_java_method_or_field_does_not_hide_a_spring_annotation() {
    const IMPORT: &str = "import org.springframework.web.bind.annotation.*;\n\n";
    for class in [
        "class C {\n    @GetMapping(\"/x\")\n    void GetMapping() {}\n}\n",
        "class C {\n    int GetMapping;\n    @GetMapping(\"/x\")\n    void GetMapping() {}\n}\n",
    ] {
        let source = format!("{IMPORT}{class}");
        assert_eq!(
            http_rows(Language::Java, &[("C.java", &source)]),
            ["spring GET /x GetMapping"],
            "{class}"
        );
    }
}

#[test]
fn a_java_type_declaration_hides_a_spring_annotation() {
    const IMPORT: &str = "import org.springframework.web.bind.annotation.*;\n\n";
    const ROUTE: &str = "class C {\n    @GetMapping(\"/x\")\n    void handler() {}\n}\n";
    for declaration in [
        "@interface GetMapping { String value(); }\n",
        "class GetMapping {}\n",
        "interface GetMapping {}\n",
        "enum GetMapping { A }\n",
        "record GetMapping(int a) {}\n",
    ] {
        let source = format!("{IMPORT}type t = *sync.Once{ROUTE}");
        let found = http_rows(Language::Java, &[("C.java", &source)]);
        assert!(found.is_empty(), "{declaration}: {found:?}");
    }
}

// Methods and the other uses of a helper.

const SERVER: &str = "var r = chi.NewRouter()\n\ntype server struct{}\n\nfunc (s server) setup() {\n\tr.Use(auth)\n}";

#[test]
fn a_guard_of_a_method_called_in_a_branch_is_conditional() {
    let entry = only_go_entry(
        CHI,
        &format!("{SERVER}\n\nfunc routes(on bool) {{\n\ts := server{{}}\n\tif on {{\n\t\ts.setup()\n\t}}\n\tr.Get(\"/x\", first)\n}}"),
    );
    assert_conditional_guard(&entry);
}

#[test]
fn a_guard_of_a_method_that_always_runs_stays_complete() {
    let entry = only_go_entry(
        CHI,
        &format!("{SERVER}\n\nfunc routes() {{\n\ts := server{{}}\n\ts.setup()\n\tr.Get(\"/x\", first)\n}}"),
    );
    assert_eq!(entry.guards, ["auth"]);
    assert!(entry.guards_complete);
}

#[test]
fn a_guard_of_a_helper_used_as_a_value_is_not_proved() {
    for body in [
        format!("{SERVER}\n\nfunc routes() {{\n\ts := server{{}}\n\tsetup := s.setup\n\tsetup()\n\tr.Get(\"/x\", first)\n}}"),
        "var r = chi.NewRouter()\n\nfunc helper() {\n\tr.Use(auth)\n}\n\nfunc routes() {\n\thooks := []func(){helper}\n\thooks[0]()\n\tr.Get(\"/x\", first)\n}".to_string(),
    ] {
        let entry = only_go_entry(CHI, &body);
        assert_conditional_guard(&entry);
    }
}

#[test]
fn a_guard_of_a_helper_called_from_another_file_is_not_proved() {
    let helper = go(CHI, "var r = chi.NewRouter()\n\nfunc helper() {\n\tr.Use(auth)\n}\n\nfunc routes() {\n\tr.Get(\"/x\", first)\n}");
    let caller = "package p\n\nfunc start(on bool) {\n\tif on {\n\t\thelper()\n\t}\n}\n";
    let found = entries(Language::Go, &[("a.go", &helper), ("b.go", caller)]);
    assert_eq!(
        found.len(),
        1,
        "{:?}",
        found.iter().map(row).collect::<Vec<_>>()
    );
    assert_conditional_guard(&found[0]);
}

#[test]
fn a_chi_route_of_a_method_called_in_a_branch_does_not_replace_a_route() {
    assert_eq!(
        go_rows(
            CHI,
            "var r = chi.NewRouter()\n\ntype server struct{}\n\nfunc (s server) setup() {\n\tr.Get(\"/x\", second)\n}\n\nfunc routes(on bool) {\n\ts := server{}\n\tr.Get(\"/x\", first)\n\tif on {\n\t\ts.setup()\n\t}\n}"
        ),
        ["chi GET /x first", "chi GET /x second"]
    );
}

/// `fallthrough` makes a case run the next case too. Omen reads each case as its own branch, so
/// it keeps both routes where the second replaces the first. No route is lost.
#[test]
fn a_chi_route_after_fallthrough_keeps_the_earlier_route() {
    assert_eq!(
        go_rows(
            CHI,
            "func routes(mode int) {\n\tr := chi.NewRouter()\n\tswitch mode {\n\tcase 1:\n\t\tr.Get(\"/x\", first)\n\t\tfallthrough\n\tdefault:\n\t\tr.Get(\"/x\", second)\n\t}\n}"
        ),
        ["chi GET /x first", "chi GET /x second"]
    );
}

#[test]
fn a_guard_of_a_helper_called_through_a_function_value_is_not_proved() {
    let entry = only_go_entry(
        CHI,
        "var r = chi.NewRouter()\n\nfunc routes(on bool) {\n\tf := helper\n\tif on {\n\t\tf()\n\t}\n\tr.Get(\"/x\", first)\n}\n\nfunc helper() {\n\tr.Use(auth)\n}",
    );
    assert_conditional_guard(&entry);
}

#[test]
fn a_route_of_a_helper_that_calls_itself_replaces_no_route() {
    assert_eq!(
        go_rows(
            CHI,
            "var r = chi.NewRouter()\n\nfunc routes(on, stop bool) {\n\tif on {\n\t\tr.Get(\"/x\", first)\n\t\thelper(stop)\n\t}\n}\n\nfunc helper(stop bool) {\n\tif stop {\n\t\treturn\n\t}\n\tr.Get(\"/x\", second)\n\thelper(true)\n}"
        ),
        ["chi GET /x first", "chi GET /x second"]
    );
}

const SPRING_ONE: &str = "import org.springframework.web.bind.annotation.GetMapping;\n\n";
const SPRING_ALL: &str = "import org.springframework.web.bind.annotation.*;\n\n";
const LOCAL_ANNOTATION: &str = "@interface GetMapping { String value(); }";

fn spring_rows(files: &[(&str, &str)]) -> Vec<String> {
    http_rows(Language::Java, files)
}

#[test]
fn a_nested_type_in_scope_hides_a_spring_import() {
    for import in [SPRING_ONE, SPRING_ALL] {
        for class in [
            format!("class C {{\n    {LOCAL_ANNOTATION}\n\n    @GetMapping(\"/x\")\n    void handler() {{}}\n}}\n"),
            format!("class D {{\n    {LOCAL_ANNOTATION}\n\n    class C {{\n        @GetMapping(\"/x\")\n        void handler() {{}}\n    }}\n}}\n"),
        ] {
            let source = format!("{import}{class}");
            let found = spring_rows(&[("src/C.java", &source)]);
            assert!(found.is_empty(), "{source}: {found:?}");
        }
    }
}

#[test]
fn a_type_nested_in_an_unrelated_class_hides_nothing() {
    for import in [SPRING_ONE, SPRING_ALL] {
        let source = format!("{import}class Routes {{\n    @GetMapping(\"/x\")\n    void handler() {{}}\n}}\n\nclass Other {{\n    {LOCAL_ANNOTATION}\n}}\n");
        assert_eq!(
            spring_rows(&[("src/Routes.java", &source)]),
            ["spring GET /x handler"],
            "{source}"
        );
    }
}

#[test]
fn a_type_of_the_package_hides_only_a_wildcard_import() {
    const ROUTES: &str = "class Routes {\n    @GetMapping(\"/x\")\n    void handler() {}\n}\n";
    let other = format!("package app;\n\n{LOCAL_ANNOTATION}\n");
    let wildcard = format!("package app;\n\n{SPRING_ALL}{ROUTES}");
    let found = spring_rows(&[
        ("src/app/GetMapping.java", &other),
        ("src/app/Routes.java", &wildcard),
    ]);
    assert!(found.is_empty(), "{found:?}");
    let single = format!("package app;\n\n{SPRING_ONE}{ROUTES}");
    assert_eq!(
        spring_rows(&[
            ("src/app/GetMapping.java", &other),
            ("src/app/Routes.java", &single)
        ]),
        ["spring GET /x handler"]
    );
    let elsewhere = spring_rows(&[
        ("src/other/GetMapping.java", &other),
        ("src/app/Routes.java", &wildcard),
    ]);
    assert_eq!(elsewhere, ["spring GET /x handler"]);
}

// The sixth review: one rule for helpers.

#[test]
fn a_guard_of_a_helper_with_a_value_use_in_another_file_is_not_proved() {
    let helper = go(
        CHI,
        "var r = chi.NewRouter()\n\nfunc helper() {\n\tr.Use(auth)\n}\n\nfunc routes() {\n\thelper()\n\tr.Get(\"/x\", first)\n}",
    );
    let other = "package p\n\nvar hook = helper\n";
    let found = entries(Language::Go, &[("a.go", &helper), ("b.go", other)]);
    assert_eq!(
        found.len(),
        1,
        "{:?}",
        found.iter().map(row).collect::<Vec<_>>()
    );
    assert_conditional_guard(&found[0]);
}

#[test]
fn mux_routes_of_two_functions_have_no_known_order() {
    assert_eq!(
        go_rows(
            MUX,
            "var r = mux.NewRouter()\n\nfunc routes() {\n\thelper()\n\tr.HandleFunc(\"/x\", second)\n}\n\nfunc helper() {\n\tr.HandleFunc(\"/x\", first)\n}"
        ),
        ["gorilla/mux ANY /x first", "gorilla/mux ANY /x second"]
    );
}

#[test]
fn a_guard_and_a_route_of_one_function_on_a_package_router_stay_complete() {
    let entry = only_go_entry(
        CHI,
        "var r = chi.NewRouter()\n\nfunc routes() {\n\tr.Use(auth)\n\tr.Get(\"/x\", first)\n}",
    );
    assert_eq!(entry.guards, ["auth"]);
    assert!(entry.guards_complete);
}

#[test]
fn a_guard_of_a_helper_is_proved_only_through_one_unconditional_call() {
    let complete = |body: &str| {
        let entry = only_go_entry(CHI, body);
        assert!(!entry.guards.is_empty(), "{body}");
        entry.guards_complete
    };
    let proved = [
        "var r = chi.NewRouter()\n\nfunc routes() {\n\thelper()\n\tr.Get(\"/x\", first)\n}\n\nfunc helper() {\n\tr.Use(auth)\n}",
        "var r = chi.NewRouter()\n\nfunc routes() {\n\touter()\n\tr.Get(\"/x\", first)\n}\n\nfunc outer() {\n\thelper()\n}\n\nfunc helper() {\n\tr.Use(auth)\n}",
    ];
    for body in proved {
        assert!(complete(body), "{body}");
    }
    let unproved = [
        "var r = chi.NewRouter()\n\nfunc routes() {\n\thelper()\n\thelper()\n\tr.Get(\"/x\", first)\n}\n\nfunc helper() {\n\tr.Use(auth)\n}",
        "var r = chi.NewRouter()\n\nfunc routes() {\n\tdefer helper()\n\tr.Get(\"/x\", first)\n}\n\nfunc helper() {\n\tr.Use(auth)\n}",
        "var r = chi.NewRouter()\n\nfunc routes() {\n\tgo helper()\n\tr.Get(\"/x\", first)\n}\n\nfunc helper() {\n\tr.Use(auth)\n}",
        "var r = chi.NewRouter()\n\nfunc routes() {\n\trun := func() { helper() }\n\trun()\n\tr.Get(\"/x\", first)\n}\n\nfunc helper() {\n\tr.Use(auth)\n}",
        "var r = chi.NewRouter()\n\nfunc routes(n int) {\n\tfor i := 0; i < n; i++ {\n\t\thelper()\n\t}\n\tr.Get(\"/x\", first)\n}\n\nfunc helper() {\n\tr.Use(auth)\n}",
        "var r = chi.NewRouter()\n\nfunc routes() {\n\tr.Get(\"/x\", first)\n}\n\nfunc helper() {\n\tr.Use(auth)\n}",
        "var r = chi.NewRouter()\n\nfunc routes(on bool) {\n\tif on {\n\t\touter()\n\t}\n\tr.Get(\"/x\", first)\n}\n\nfunc outer() {\n\thelper()\n}\n\nfunc helper() {\n\tr.Use(auth)\n}",
        "var r = chi.NewRouter()\n\nfunc routes() {\n\tone()\n\ttwo()\n\tr.Get(\"/x\", first)\n}\n\nfunc one() {\n\thelper()\n}\n\nfunc two() {\n\thelper()\n}\n\nfunc helper() {\n\tr.Use(auth)\n}",
        "var r = chi.NewRouter()\n\ntype a struct{}\n\ntype b struct{}\n\nfunc (a) setup() {\n\tr.Use(auth)\n}\n\nfunc (b) setup() {}\n\nfunc routes(x a) {\n\tx.setup()\n\tr.Get(\"/x\", first)\n}",
    ];
    for body in unproved {
        assert!(!complete(body), "{body}");
    }
}

const GIN: &str = "\t\"github.com/gin-gonic/gin\"";

#[test]
fn a_gin_route_before_a_guard_of_another_function_is_not_complete() {
    let entry = only_go_entry(
        GIN,
        "var r = gin.New()\n\nfunc routes(on bool) {\n\tif on {\n\t\thelper()\n\t}\n\tr.GET(\"/x\", first)\n}\n\nfunc helper() {\n\tr.Use(auth)\n}",
    );
    assert!(!entry.guards_complete, "{:?}", entry.guards);
    assert_eq!(
        entry.guards_unknown_reason,
        Some(GuardsUnknownReason::ConditionalMiddleware)
    );
}

#[test]
#[ignore = "timing: run in release"]
fn timing_many_methods_and_calls_of_one_name_cost_linear_time() {
    assert_scales_linearly("methods of one name", 2_000, |size| {
        let mut body = String::from("var r = chi.NewRouter()\n\n");
        for method in 0..size {
            writeln!(
                body,
                "type T{method} struct{{}}\n\nfunc (T{method}) setup() {{}}\n"
            )
            .unwrap();
        }
        body.push_str("func use(x interface{ setup() }) {\n");
        for _ in 0..size {
            body.push_str("\tx.setup()\n");
        }
        body.push_str("\tr.Get(\"/x\", first)\n}");
        search_time(Language::Go, "main.go", &go(CHI, &body))
    });
}

/// Each Python form after `from django.urls import path`, and if it binds `path` again in the
/// module.
#[test]
fn each_python_form_has_a_known_effect_on_a_django_import() {
    let forms: [(&str, bool); 38] = [
        ("path = fake\n", true),
        ("path += fake\n", true),
        ("path: object = fake\n", true),
        ("path: object\n", false),
        ("path, other = fake, fake\n", true),
        ("[path, other] = fake, fake\n", true),
        ("*path, other = [fake]\n", true),
        ("for path in []:\n    pass\n", true),
        ("with gate() as path:\n    pass\n", true),
        ("with gate() as (path, other):\n    pass\n", true),
        (
            "try:\n    pass\nexcept ValueError as path:\n    pass\n",
            true,
        ),
        ("import other as path\n", true),
        ("from other import thing as path\n", true),
        ("def path():\n    pass\n", true),
        ("class path:\n    pass\n", true),
        ("(path := fake)\n", true),
        ("[(path := fake) for _ in [0]]\n", true),
        ("{(path := fake) for _ in [0]}\n", true),
        ("{0: (path := fake) for _ in [0]}\n", true),
        ("list((path := fake) for _ in [0])\n", true),
        ("check = lambda unused=(path := fake): None\n", true),
        ("match 1:\n    case path:\n        pass\n", true),
        ("match 1:\n    case [path]:\n        pass\n", true),
        ("match 1:\n    case other.path:\n        pass\n", false),
        ("def configure():\n    global path\n    path = fake\n", true),
        (
            "def configure():\n    global path\n    import other as path\n",
            true,
        ),
        (
            "def configure():\n    global path\n    [(path := fake) for _ in [0]]\n",
            true,
        ),
        (
            "def outer():\n    def inner():\n        global path\n        path = fake\n",
            true,
        ),
        ("class Holder:\n    global path\n    path = fake\n", true),
        ("def configure():\n    global path\n", false),
        (
            "def configure():\n    global path\n    print(path)\n",
            false,
        ),
        ("def configure():\n    path = fake\n", false),
        ("def configure(path=fake):\n    pass\n", false),
        ("class Holder:\n    path = fake\n", false),
        ("values = [path for path in [0]]\n", false),
        ("check = lambda: (path := fake)\n", false),
        ("check = lambda path: path\n", false),
        (
            "def outer():\n    global path\n    def inner():\n        path = fake\n",
            false,
        ),
    ];
    for (form, rebinds) in forms {
        let found = django_rows(form);
        assert_eq!(found.is_empty(), rebinds, "{form}: {found:?}");
    }
}

// The seventh review: code that may not run.

const ECHO: &str = "\t\"github.com/labstack/echo/v4\"";

/// The guard of each route of the file, and if the list is complete.
fn go_guards(imports: &str, body: &str) -> Vec<(String, Vec<String>, bool)> {
    let source = go(imports, body);
    let mut found: Vec<(String, Vec<String>, bool)> =
        entries(Language::Go, &[("main.go", &source)])
            .iter()
            .filter(|entry| entry.kind == EntryKind::HttpHandler)
            .map(|entry| (row(entry), entry.guards.clone(), entry.guards_complete))
            .collect();
    found.sort();
    found
}

fn assert_all_conditional(imports: &str, body: &str) {
    let found = go_guards(imports, body);
    assert!(!found.is_empty(), "{body}");
    for entry in only_rows(imports, body) {
        assert_conditional_guard(&entry);
    }
}

fn only_rows(imports: &str, body: &str) -> Vec<EntryPoint> {
    let source = go(imports, body);
    entries(Language::Go, &[("main.go", &source)])
        .into_iter()
        .filter(|entry| entry.kind == EntryKind::HttpHandler)
        .collect()
}

const HELPER_BOOL: &str = "func helper() bool {\n\tr.Use(auth)\n\treturn true\n}";
const HELPER: &str = "func helper() {\n\tr.Use(auth)\n}";

#[test]
fn a_call_that_may_not_be_evaluated_does_not_prove_a_guard() {
    for body in [
        format!("var r = chi.NewRouter()\n\nfunc main() {{\n\t_ = len(nil) > 0 && helper()\n\tr.Get(\"/x\", first)\n}}\n\n{HELPER_BOOL}"),
        format!("var r = chi.NewRouter()\n\nfunc main() {{\n\tenabled := len(nil) == 0\n\tif enabled || helper() {{\n\t}}\n\tr.Get(\"/x\", first)\n}}\n\n{HELPER_BOOL}"),
        format!("var r = chi.NewRouter()\n\nvar _ = len(nil) > 0 && helper()\n\nfunc main() {{\n\tr.Get(\"/x\", first)\n}}\n\n{HELPER_BOOL}"),
        format!("var r = chi.NewRouter()\n\nfunc main() {{\n\tfor i := 0; i < 0 && helper(); i++ {{\n\t}}\n\tr.Get(\"/x\", first)\n}}\n\n{HELPER_BOOL}"),
        format!("var r = chi.NewRouter()\n\nfunc main() {{\n\tfor i := 0; i < 0; helper() {{\n\t}}\n\tr.Get(\"/x\", first)\n}}\n\n{HELPER}"),
        "var r = chi.NewRouter()\n\nfunc main() {\n\tfor i := 0; i < 0; r.Use(auth) {\n\t}\n\tr.Get(\"/x\", first)\n}".to_string(),
    ] {
        assert_all_conditional(CHI, &body);
    }
}

#[test]
fn an_early_exit_before_a_guard_makes_it_conditional() {
    let cases = [
        // `return` in the caller before the call.
        format!("var r = chi.NewRouter()\n\nfunc main() {{\n\touter(len(nil) > 0)\n\tr.Get(\"/x\", first)\n}}\n\nfunc outer(skip bool) {{\n\tif skip {{\n\t\treturn\n\t}}\n\thelper()\n}}\n\n{HELPER}"),
        // `return` in the helper before the guard.
        "var r = chi.NewRouter()\n\nfunc main() {\n\thelper(len(nil) > 0)\n\tr.Get(\"/x\", first)\n}\n\nfunc helper(skip bool) {\n\tif skip {\n\t\treturn\n\t}\n\tr.Use(auth)\n}".to_string(),
        // `goto` over the guard.
        "var r = chi.NewRouter()\n\nfunc main() {\n\thelper(len(nil) > 0)\n\tr.Get(\"/x\", first)\n}\n\nfunc helper(skip bool) {\n\tif skip {\n\t\tgoto done\n\t}\n\tr.Use(auth)\ndone:\n}".to_string(),
        "var r = chi.NewRouter()\n\nfunc main() {\n\thelper()\n\tr.Get(\"/x\", first)\n}\n\nfunc helper() {\n\tgoto end\n\tr.Use(auth)\nend:\n}".to_string(),
        // A guard that no path reaches.
        "var r = chi.NewRouter()\n\nfunc main() {\n\thelper()\n\tr.Get(\"/x\", first)\n}\n\nfunc helper() {\n\treturn\n\tr.Use(auth)\n}".to_string(),
        // A recovered panic before the guard.
        "var r = chi.NewRouter()\n\nfunc main() {\n\tsafe()\n\tr.Get(\"/x\", first)\n}\n\nfunc safe() {\n\tdefer func() { recover() }()\n\thelper()\n}\n\nfunc helper() {\n\tif len(nil) == 0 {\n\t\tpanic(\"x\")\n\t}\n\tr.Use(auth)\n}".to_string(),
        // A call that can panic, in a repository that recovers.
        "var r = chi.NewRouter()\n\nfunc main() {\n\tsafe()\n\tr.Get(\"/x\", first)\n}\n\nfunc safe() {\n\tdefer func() { recover() }()\n\thelper()\n}\n\nfunc check() {\n\tif len(nil) == 0 {\n\t\tpanic(\"x\")\n\t}\n}\n\nfunc helper() {\n\tcheck()\n\tr.Use(auth)\n}".to_string(),
        // A loop with no end before the call.
        format!("var r = chi.NewRouter()\n\nfunc main() {{\n\tgo func() {{ r.Get(\"/x\", first) }}()\n\tstart()\n}}\n\nfunc start() {{\n\tfor {{\n\t}}\n\thelper()\n}}\n\n{HELPER}"),
        // An exit before the guard in the body of the route.
        "var r = chi.NewRouter()\n\nfunc main() {\n\tif len(nil) == 0 {\n\t\treturn\n\t}\n\tr.Use(auth)\n\tother()\n}\n\nfunc other() {\n\tr.Get(\"/x\", first)\n}".to_string(),
        // A factory that can return before the guard.
        "func newRouter() *chi.Mux {\n\tr := chi.NewRouter()\n\tif len(nil) > 0 {\n\t\treturn r\n\t}\n\tr.Use(auth)\n\treturn r\n}\n\nfunc main() {\n\tr := newRouter()\n\tr.Get(\"/x\", first)\n}".to_string(),
    ];
    for body in &cases {
        assert_all_conditional(CHI, body);
    }
    assert_all_conditional(
        ECHO,
        "var e = echo.New()\n\nfunc main() {\n\touter(len(nil) > 0)\n\te.GET(\"/x\", first)\n}\n\nfunc outer(skip bool) {\n\tif skip {\n\t\treturn\n\t}\n\te.Use(auth)\n}",
    );
    assert_all_conditional(
        MUX,
        "var r = mux.NewRouter()\n\nfunc main() {\n\touter(len(nil) > 0)\n\tr.HandleFunc(\"/x\", first)\n}\n\nfunc outer(skip bool) {\n\tif skip {\n\t\treturn\n\t}\n\tr.Use(auth)\n}",
    );
}

#[test]
fn a_route_after_a_guard_in_one_body_sees_the_guard_after_an_exit() {
    let found = go_guards(
        CHI,
        "var r = chi.NewRouter()\n\nfunc main() {\n\tr.Get(\"/y\", first)\n\tif len(nil) == 0 {\n\t\treturn\n\t}\n\tr.Use(auth)\n\tr.Get(\"/x\", first)\n}",
    );
    assert_eq!(
        found,
        [
            (
                "chi GET /x first".to_string(),
                vec!["auth".to_string()],
                true
            ),
            (
                "chi GET /y first".to_string(),
                vec!["auth".to_string()],
                false
            ),
        ]
    );
    for body in [
        "func newRouter() *chi.Mux {\n\tr := chi.NewRouter()\n\tr.Use(auth)\n\treturn r\n}\n\nfunc main() {\n\tr := newRouter()\n\tr.Get(\"/x\", first)\n}",
        "var r = chi.NewRouter()\n\nfunc main() {\n\touter()\n\tr.Get(\"/x\", first)\n}\n\nfunc outer() {\n\thelper()\n}\n\nfunc helper() {\n\tr.Use(auth)\n}",
    ] {
        let found = go_guards(CHI, body);
        assert_eq!(found.len(), 1, "{body}");
        assert!(found[0].2, "{body}");
    }
}

#[test]
fn each_python_pattern_capture_hides_a_django_import() {
    for form in [
        "match 1:\n    case [*path]:\n        pass\n",
        "match 1:\n    case {**path}:\n        pass\n",
        "match 1:\n    case object(__class__=path):\n        pass\n",
        "match 1:\n    case 1 as path:\n        pass\n",
        "match 1:\n    case [path] | [path, 1]:\n        pass\n",
        "match 1:\n    case [1, path] | path:\n        pass\n",
        "match 1:\n    case [1 as path]:\n        pass\n",
        "match 1:\n    case object(x=[*path]):\n        pass\n",
        "type path[T] = list[T]\n",
        "match 1:\n    case {\"k\": path}:\n        pass\n",
        "match 1:\n    case (path, other):\n        pass\n",
        "type path = int\n",
    ] {
        let found = django_rows(form);
        assert!(found.is_empty(), "{form}: {found:?}");
    }
    for form in [
        "match 1:\n    case other.path:\n        pass\n",
        "match 1:\n    case path.other:\n        pass\n",
        "match 1:\n    case object(path=1):\n        pass\n",
    ] {
        assert_eq!(django_rows(form).len(), 1, "{form}");
    }
}

#[test]
fn a_factory_with_a_conditional_guard_gives_a_conditional_route() {
    assert_all_conditional(
        CHI,
        "func newRouter() *chi.Mux {\n\tr := chi.NewRouter()\n\tif len(nil) > 0 {\n\t\tr.Use(auth)\n\t}\n\treturn r\n}\n\nfunc main() {\n\tr := newRouter()\n\tr.Get(\"/x\", first)\n}",
    );
}

#[test]
#[ignore = "timing: run in release"]
fn timing_many_exits_and_a_long_chain_of_panics_cost_linear_time() {
    assert_scales_linearly("exits and panics", 2_000, |size| {
        let mut body = String::from("var r = chi.NewRouter()\n\n");
        for function in 0..size {
            writeln!(body, "func f{function}() {{\n\tf{}()\n}}\n", function + 1).unwrap();
        }
        writeln!(body, "func f{size}() {{\n\tpanic(\"x\")\n}}\n").unwrap();
        body.push_str("func main(c bool) {\n\tf0()\n");
        for _ in 0..size {
            body.push_str("\tif c {\n\t\treturn\n\t}\n\tr.Use(auth)\n\tr.Get(\"/x\", first)\n");
        }
        body.push('}');
        search_time(Language::Go, "main.go", &go(CHI, &body))
    });
}

// The eighth review.

#[test]
fn a_conditional_guard_of_a_nested_factory_stays_conditional() {
    let inner = "var c = len(os.Args) > 5\n\nfunc logs(next http.Handler) http.Handler { return next }\n\nfunc inner() *chi.Mux {\n\tr := chi.NewRouter()\n\tif c {\n\t\treturn r\n\t}\n\tr.Use(auth)\n\treturn r\n}";
    let two = format!("{inner}\n\nfunc outer() *chi.Mux {{\n\tr := inner()\n\tr.Use(logs)\n\treturn r\n}}\n\nfunc main() {{\n\ta := outer()\n\ta.Get(\"/n\", first)\n}}");
    let three = format!("{inner}\n\nfunc middle() *chi.Mux {{\n\tr := inner()\n\treturn r\n}}\n\nfunc outer() *chi.Mux {{\n\tr := middle()\n\tr.Use(logs)\n\treturn r\n}}\n\nfunc main() {{\n\ta := outer()\n\ta.Get(\"/n\", first)\n}}");
    let imports = format!("{CHI}\n\t\"os\"");
    for body in [two, three] {
        let found = only_rows(&imports, &body);
        assert_eq!(found.len(), 1, "{body}");
        assert_eq!(found[0].guards, ["auth", "logs"]);
        assert_eq!(
            found[0].guards_unknown_reason,
            Some(GuardsUnknownReason::ConditionalMiddleware),
            "{body}"
        );
    }
}

#[test]
fn a_defer_that_is_not_a_literal_without_recover_can_recover() {
    let helper = "func helper() {\n\tr.Use(auth)\n}";
    for defer in ["defer rec()", "defer g.rec()", "defer recLiteral()"] {
        let body = format!("var r = chi.NewRouter()\n\ntype G struct{{}}\n\nvar g G\n\nfunc rec() {{ recover() }}\n\nfunc (G) rec() {{ recover() }}\n\nvar recLiteral = func() {{ recover() }}\n\nfunc main() {{\n\tsafe()\n\tr.Get(\"/x\", first)\n}}\n\nfunc safe() {{\n\t{defer}\n\thelper()\n}}\n\n{helper}");
        assert_all_conditional(CHI, &body);
    }
    // A literal that calls a function that calls `recover` does not recover.
    for literal in ["func() { println() }", "func() { rec() }"] {
        let found = go_guards(
            CHI,
            &format!("var r = chi.NewRouter()\n\nfunc rec() {{ recover() }}\n\nfunc main() {{\n\tsafe()\n\tr.Get(\"/x\", first)\n}}\n\nfunc safe() {{\n\tdefer {literal}()\n\thelper()\n}}\n\nfunc helper() {{\n\tr.Use(auth)\n}}"),
        );
        assert_eq!(found.len(), 1);
        assert!(found[0].2, "{literal}: {found:?}");
    }
}

#[test]
fn an_exit_before_the_router_is_made_does_not_make_its_guard_conditional() {
    for body in [
        "func main() {\n\tif len(nil) == 0 {\n\t\treturn\n\t}\n\tr := chi.NewRouter()\n\tr.Use(auth)\n\tr.Get(\"/x\", first)\n}",
        "func main() {\n\tif len(nil) == 0 {\n\t\tpanic(\"x\")\n\t}\n\tr := chi.NewRouter()\n\tr.Use(auth)\n\tr.Get(\"/x\", first)\n}",
    ] {
        let found = go_guards(CHI, body);
        assert_eq!(found.len(), 1, "{body}");
        assert!(found[0].2, "{body}: {found:?}");
    }
}

// The ninth review: a defer that can recover a panic of a library call.

const RECOVER_DEFERS: [&str; 2] = ["defer rec()", "defer func() { recover() }()"];

fn with_regexp(imports: &str) -> String {
    format!("{imports}\n\t\"regexp\"")
}

#[test]
fn each_guard_after_a_defer_that_can_recover_is_conditional() {
    let prelude = "var pattern = \"(\"\n\nfunc rec() { recover() }";
    let mut cases: Vec<(&str, String)> = Vec::new();
    for defer in RECOVER_DEFERS {
        cases.extend([
            (ECHO, format!("{prelude}\n\nvar e = echo.New()\n\nfunc routes() {{\n\t{defer}\n\te.GET(\"/x\", first)\n\tregexp.MustCompile(pattern)\n\te.Use(auth)\n}}\n\nfunc main() {{\n\troutes()\n}}")),
            (MUX, format!("{prelude}\n\nvar r = mux.NewRouter()\n\nfunc routes() {{\n\t{defer}\n\tr.HandleFunc(\"/x\", first)\n\tregexp.MustCompile(pattern)\n\tr.Use(auth)\n}}\n\nfunc main() {{\n\troutes()\n}}")),
            (ECHO, format!("{prelude}\n\nfunc serve() {{\n\t{defer}\n\te := echo.New()\n\te.GET(\"/x\", first)\n\tgo e.Start(\":1\")\n\tregexp.MustCompile(pattern)\n\te.Use(auth)\n}}\n\nfunc main() {{\n\tserve()\n}}")),
            (CHI, format!("{prelude}\n\nfunc newAPI() (r *chi.Mux) {{\n\t{defer}\n\tr = chi.NewRouter()\n\tregexp.MustCompile(pattern)\n\tr.Use(auth)\n\treturn r\n}}\n\nfunc main() {{\n\ta := newAPI()\n\ta.Get(\"/x\", first)\n}}")),
            (CHI, format!("{prelude}\n\nfunc main() {{\n\t{defer}\n\tr := chi.NewRouter()\n\tregexp.MustCompile(pattern)\n\tr.Use(auth)\n\tr.Get(\"/x\", first)\n}}")),
            (CHI, format!("{prelude}\n\nvar r = chi.NewRouter()\n\nfunc main() {{\n\tsafe()\n}}\n\nfunc safe() {{\n\t{defer}\n\thelper()\n}}\n\nfunc helper() {{\n\tr.Get(\"/x\", first)\n\tregexp.MustCompile(pattern)\n\tr.Use(auth)\n}}")),
        ]);
    }
    // A literal that defers a function that recovers.
    cases.push((CHI, format!("{prelude}\n\nvar r = chi.NewRouter()\n\nfunc main() {{\n\tsafe()\n\tr.Get(\"/x\", first)\n}}\n\nfunc safe() {{\n\tdefer func() {{\n\t\tdefer func() {{ recover() }}()\n\t}}()\n\thelper()\n}}\n\nfunc helper() {{\n\tregexp.MustCompile(pattern)\n\tr.Use(auth)\n}}")));
    for (imports, body) in &cases {
        assert_all_conditional(&with_regexp(imports), body);
    }
    // A defer after the guard does not change it.
    let found = go_guards(
        &with_regexp(CHI),
        "var pattern = \"(\"\n\nfunc rec() { recover() }\n\nvar r = chi.NewRouter()\n\nfunc main() {\n\thelper()\n\tr.Get(\"/x\", first)\n\tregexp.MustCompile(pattern)\n}\n\nfunc helper() {\n\tr.Use(auth)\n\tdefer rec()\n}",
    );
    assert_eq!(found.len(), 1);
    assert!(found[0].2, "{found:?}");
}

#[test]
#[ignore = "timing: run in release"]
fn timing_many_recovering_defers_and_a_long_chain_of_calls_cost_linear_time() {
    assert_scales_linearly("recovering defers", 2_000, |size| {
        let mut body = String::from("var r = chi.NewRouter()\n\nfunc rec() { recover() }\n\n");
        for function in 0..size {
            writeln!(
                body,
                "func f{function}() {{\n\tdefer rec()\n\tr.Use(auth)\n\tf{}()\n}}\n",
                function + 1
            )
            .unwrap();
        }
        writeln!(body, "func f{size}() {{\n\tr.Get(\"/x\", first)\n}}\n").unwrap();
        body.push_str("func main() {\n\tf0()\n}");
        search_time(Language::Go, "main.go", &go(CHI, &body))
    });
}

// The tenth review: the code that a call after a recovering defer can reach.

#[test]
fn each_reference_after_a_defer_that_can_recover_reaches_its_function() {
    let inner =
        "func inner() {\n\te.GET(\"/x\", first)\n\tregexp.MustCompile(pattern)\n\te.Use(auth)\n}";
    let prelude = "var pattern = \"(\"\n\nfunc rec() { recover() }\n\nvar e = echo.New()\n\nfunc main() {\n\troutes()\n}";
    for (routes, extra) in [
        ("f := inner\n\tf()", inner.to_string()),
        ("hook()", format!("var hook = inner\n\n{inner}")),
        ("each(inner)", format!("func each(f func()) {{ f() }}\n\n{inner}")),
        ("helper()", format!("func helper() {{\n\trun := func() {{ inner() }}\n\trun()\n}}\n\n{inner}")),
        (
            "var t T\n\tf := t.inner\n\tf()",
            "type T struct{}\n\nfunc (T) inner() {\n\te.GET(\"/x\", first)\n\tregexp.MustCompile(pattern)\n\te.Use(auth)\n}".to_string(),
        ),
        // Go runs a later defer first, and the earlier defer recovers its panic.
        ("defer inner()", inner.to_string()),
    ] {
        let body = format!("{prelude}\n\nfunc routes() {{\n\tdefer rec()\n\t{routes}\n}}\n\n{extra}");
        assert_all_conditional(&with_regexp(ECHO), &body);
    }
    // A function that only a `go` statement reaches runs in another goroutine.
    let found = go_guards(
        &with_regexp(ECHO),
        &format!("{prelude}\n\nfunc routes() {{\n\tdefer rec()\n\tgo inner()\n}}\n\n{inner}"),
    );
    assert_eq!(found.len(), 1);
    assert!(found[0].2, "{found:?}");
}

#[test]
#[ignore = "timing: run in release"]
fn timing_a_long_chain_of_function_values_after_a_recovering_defer_costs_linear_time() {
    assert_scales_linearly("function values", 2_000, |size| {
        let mut body = String::from("var r = chi.NewRouter()\n\nfunc rec() { recover() }\n\n");
        for function in 0..size {
            writeln!(
                body,
                "var hook{function} = f{function}\n\nfunc f{function}() {{\n\tnext := hook{}\n\tnext()\n}}\n",
                function + 1
            )
            .unwrap();
        }
        writeln!(body, "var hook{size} = f{size}\n\nfunc f{size}() {{\n\tr.Get(\"/x\", first)\n\tr.Use(auth)\n}}\n").unwrap();
        body.push_str("func main() {\n\tdefer rec()\n\tf0()\n}");
        search_time(Language::Go, "main.go", &go(CHI, &body))
    });
}

// The eleventh review: a call through a value after a recovering defer.

const INNER: &str =
    "func inner() {\n\te.GET(\"/x\", first)\n\tregexp.MustCompile(pattern)\n\te.Use(auth)\n}";

/// Asserts that the guard of `inner` is conditional when `routes` runs `body` after a
/// recovering defer, with `extra` declarations.
fn assert_reached_through_a_value(extra: &str, body: &str) {
    assert_reached_with(&with_regexp(ECHO), extra, body);
}

/// As `assert_reached_through_a_value`, with the imports `imports`.
fn assert_reached_with(imports: &str, extra: &str, body: &str) {
    let source = format!("var pattern = \"(\"\n\nfunc rec() {{ recover() }}\n\nvar e = echo.New()\n\nfunc main() {{\n\troutes()\n}}\n\n{extra}\n\nfunc routes() {{\n{body}\n}}\n\n{INNER}");
    assert_all_conditional(imports, &source);
}

#[test]
fn a_call_of_a_local_function_value_after_a_recovering_defer_reaches_the_file() {
    assert_reached_through_a_value(
        "",
        "\tvar f func()\n\tf = func() {}\n\tf = inner\n\tdefer rec()\n\tf()",
    );
}

#[test]
fn a_call_of_a_package_variable_that_a_function_sets_reaches_the_file() {
    assert_reached_through_a_value(
        "var hook func()\n\nfunc setup() {\n\thook = inner\n}",
        "\tsetup()\n\tdefer rec()\n\thook()",
    );
}

#[test]
fn a_call_of_a_package_variable_that_init_sets_reaches_the_file() {
    assert_reached_through_a_value(
        "var hook func()\n\nfunc init() { hook = inner }",
        "\tdefer rec()\n\thook()",
    );
}

#[test]
fn a_call_of_a_struct_field_after_a_recovering_defer_reaches_the_file() {
    assert_reached_through_a_value(
        "type S struct{ f func() }\n\nvar s S\n\nfunc init() {\n\ts.f = inner\n}",
        "\tdefer rec()\n\ts.f()",
    );
}

#[test]
fn a_package_variable_in_a_group_reaches_its_value() {
    assert_reached_through_a_value("var (\n\thook = inner\n)", "\tdefer rec()\n\thook()");
}

#[test]
fn a_chain_of_package_variables_in_a_group_reaches_its_value() {
    assert_reached_through_a_value("var (\n\ta = inner\n\tb = a\n)", "\tdefer rec()\n\tb()");
}

#[test]
fn a_package_router_in_a_group_that_a_function_sets_again_is_not_trusted() {
    let body = "func reset() {\n\tr = chi.NewRouter()\n}\n\nfunc main() {\n\tr.Use(auth)\n\treset()\n\tr.Get(\"/x\", first)\n}";
    let plain = go_guards(CHI, &format!("var r = chi.NewRouter()\n\n{body}"));
    let grouped = go_guards(CHI, &format!("var (\n\tr = chi.NewRouter()\n)\n\n{body}"));
    assert_eq!(grouped, plain);
}

#[test]
fn a_call_of_a_known_function_keeps_the_reach_of_its_references() {
    // Each call after the `defer` is of a function of the file, a method of the file on the
    // receiver `t`, a builtin, a conversion, or a function literal, so `other` is not reached.
    let source = "var pattern = \"(\"\n\nfunc rec() { recover() }\n\nvar e = echo.New()\n\ntype T struct{ name string }\n\nfunc (T) run() {}\n\nfunc main() {\n\tT{}.routes()\n\tother()\n}\n\nfunc (t T) routes() {\n\tdefer rec()\n\tt.run()\n\thelper()\n\tfunc() {}()\n\t_ = len(pattern)\n\t_ = string(\"x\")\n\t_ = T(t)\n}\n\nfunc helper() {}\n\nfunc other() {\n\te.Use(auth)\n\te.GET(\"/x\", first)\n}";
    let found = go_guards(&with_regexp(ECHO), source);
    assert_eq!(found.len(), 1);
    assert!(found[0].2, "{found:?}");
}

#[test]
#[ignore = "timing: run in release"]
fn timing_one_package_variable_spec_with_many_names_costs_linear_time() {
    assert_scales_linearly("names of one spec", 4_000, |size| {
        let names: Vec<String> = (0..size).map(|index| format!("v{index}")).collect();
        let values: Vec<String> = (0..size).map(|index| format!("g{index}")).collect();
        let mut body = String::from("var r = chi.NewRouter()\n\nfunc rec() { recover() }\n\n");
        writeln!(body, "var {} = {}\n", names.join(", "), values.join(", ")).unwrap();
        for index in 0..size {
            writeln!(body, "func g{index}() {{ v{}() }}\n", (index + 1) % size).unwrap();
        }
        body.push_str("func main() {\n\tdefer rec()\n\tv0()\n\tinner()\n}\n\nfunc inner() {\n\tr.Get(\"/x\", first)\n\tr.Use(auth)\n}");
        search_time(Language::Go, "main.go", &go(CHI, &body))
    });
}

#[test]
fn a_call_of_an_embedded_field_after_a_recovering_defer_reaches_the_file() {
    assert_reached_through_a_value(
        "type H func()\n\ntype S struct{ H }\n\nvar s S\n\nfunc init() {\n\ts.H = inner\n}",
        "\tdefer rec()\n\ts.H()",
    );
}

// The twelfth review: a library call can call a value of the file back.

const SORT_SYNC: &str = "\t\"github.com/labstack/echo/v4\"\n\t\"regexp\"\n\t\"sort\"\n\t\"sync\"";

const BY_NAME: &str = "type byName []int\n\nfunc (b byName) Len() int { return len(b) }\n\nfunc (b byName) Less(i, j int) bool { inner(); return false }\n\nfunc (b byName) Swap(i, j int) {}";

#[test]
fn a_library_call_of_a_local_function_value_reaches_the_file() {
    assert_reached_with(
        SORT_SYNC,
        "",
        "\tf := inner\n\tvar once sync.Once\n\tdefer rec()\n\tonce.Do(f)",
    );
}

#[test]
fn a_library_call_of_a_package_function_value_reaches_the_file() {
    assert_reached_with(
        SORT_SYNC,
        "var once sync.Once\n\nvar task func()",
        "\ttask = inner\n\tdefer rec()\n\tonce.Do(task)",
    );
}

#[test]
fn a_library_call_of_a_registered_function_reaches_the_file() {
    assert_reached_with(
        SORT_SYNC,
        "var tasks = map[string]func(){}\n\nfunc register(name string, f func()) { tasks[name] = f }",
        "\tregister(\"a\", inner)\n\tdefer rec()\n\tvar once sync.Once\n\tonce.Do(tasks[\"a\"])",
    );
}

#[test]
fn a_library_call_of_the_methods_of_a_literal_reaches_the_file() {
    assert_reached_with(
        SORT_SYNC,
        BY_NAME,
        "\tdefer rec()\n\tsort.Sort(byName{1, 2})",
    );
}

#[test]
fn a_library_call_of_the_methods_of_a_local_reaches_the_file() {
    assert_reached_with(
        SORT_SYNC,
        BY_NAME,
        "\tv := byName{1, 2}\n\tdefer rec()\n\tsort.Sort(v)",
    );
}

#[test]
fn a_call_of_a_package_function_after_a_recovering_defer_reaches_the_file() {
    let source = "var pattern = \"(\"\n\nfunc rec() { recover() }\n\nvar e = echo.New()\n\nfunc main() {\n\troutes()\n\tother()\n}\n\nfunc routes() {\n\tdefer rec()\n\t_ = strings.TrimSpace(\"\")\n}\n\nfunc other() {\n\te.Use(auth)\n\te.GET(\"/x\", first)\n}";
    assert_all_conditional(&format!("{}\n\t\"strings\"", with_regexp(ECHO)), source);
}

// The thirteenth review: a selector call is known only on the receiver of its method.

#[test]
fn a_library_call_with_the_name_of_a_method_of_the_file_reaches_the_file() {
    assert_reached_with(
        SORT_SYNC,
        "type job struct{}\n\nfunc (job) Do(f func()) {}",
        "\tf := inner\n\tvar once sync.Once\n\tdefer rec()\n\tonce.Do(f)",
    );
}

#[test]
fn a_package_call_with_the_name_of_a_method_of_the_file_reaches_the_file() {
    assert_reached_with(
        SORT_SYNC,
        &format!("type T struct{{}}\n\nfunc (T) Sort(x sort.Interface) {{}}\n\n{BY_NAME}"),
        "\tdefer rec()\n\tsort.Sort(byName{1, 2})",
    );
}

#[test]
fn a_method_call_on_a_local_after_a_recovering_defer_reaches_the_file() {
    assert_reached_with(
        SORT_SYNC,
        "type T struct{}\n\nfunc (T) run() {}",
        "\tdefer rec()\n\tvar t T\n\tt.run()",
    );
}

#[test]
fn a_method_call_on_a_name_that_hides_the_receiver_reaches_the_file() {
    let source = format!(
        "var pattern = \"(\"\n\nfunc rec() {{ recover() }}\n\nvar e = echo.New()\n\nfunc main() {{\n\tT{{}}.routes()\n}}\n\ntype T struct{{}}\n\nfunc (T) Do(f func()) {{}}\n\nfunc (t T) routes() {{\n\tf := inner\n\tdefer rec()\n\tif true {{\n\t\tvar t sync.Once\n\t\tt.Do(f)\n\t}}\n}}\n\n{INNER}"
    );
    assert_all_conditional(SORT_SYNC, &source);
}

#[test]
fn a_method_call_on_a_name_that_a_select_receive_declares_reaches_the_file() {
    let source = format!(
        "var pattern = \"(\"\n\nfunc rec() {{ recover() }}\n\nvar e = echo.New()\n\nfunc main() {{\n\tT{{}}.routes(make(chan *sync.Once, 1))\n}}\n\ntype T struct{{}}\n\nfunc (T) Do(f func()) {{}}\n\nfunc (t T) routes(ch chan *sync.Once) {{\n\tf := inner\n\tdefer rec()\n\tselect {{\n\tcase t := <-ch:\n\t\tt.Do(f)\n\t}}\n}}\n\n{INNER}"
    );
    assert_all_conditional(SORT_SYNC, &source);
}

#[test]
fn a_method_call_on_a_name_that_a_select_receive_with_ok_declares_reaches_the_file() {
    let source = format!(
        "var pattern = \"(\"\n\nfunc rec() {{ recover() }}\n\nvar e = echo.New()\n\nfunc main() {{\n\tT{{}}.routes(make(chan *sync.Once, 1))\n}}\n\ntype T struct{{}}\n\nfunc (T) Do(f func()) {{}}\n\nfunc (t T) routes(ch chan *sync.Once) {{\n\tf := inner\n\tdefer rec()\n\tselect {{\n\tcase t, ok := <-ch:\n\t\t_ = ok\n\t\tt.Do(f)\n\t}}\n}}\n\n{INNER}"
    );
    assert_all_conditional(SORT_SYNC, &source);
}

#[test]
fn a_select_receive_that_assigns_the_receiver_keeps_its_method_calls_known() {
    // `case t = <-ch` assigns a value of the type of `t` and declares no name, so `t.run()`
    // is a call on the receiver, and `other` is not reached.
    let source = "var pattern = \"(\"\n\nfunc rec() { recover() }\n\nvar e = echo.New()\n\ntype T struct{}\n\nfunc (T) run() {}\n\nfunc main() {\n\tT{}.routes(make(chan T, 1))\n\tother()\n}\n\nfunc (t T) routes(ch chan T) {\n\tdefer rec()\n\tselect {\n\tcase t = <-ch:\n\t\tt.run()\n\t}\n}\n\nfunc other() {\n\te.Use(auth)\n\te.GET(\"/x\", first)\n}";
    let found = go_guards(&with_regexp(ECHO), source);
    assert_eq!(found.len(), 1);
    assert!(found[0].2, "{found:?}");
}

#[test]
fn a_method_call_on_a_local_type_that_hides_the_receiver_reaches_the_file() {
    let source = format!(
        "var pattern = \"(\"\n\nfunc rec() {{ recover() }}\n\nvar e = echo.New()\n\nfunc main() {{\n\tT{{}}.routes()\n}}\n\ntype T struct{{}}\n\nfunc (T) Do(f func()) {{}}\n\nfunc (t T) routes() {{\n\tf := inner\n\tdefer rec()\n\tif true {{\n\t\ttype t = *sync.Once\n\t\tt.Do(new(sync.Once), f)\n\t}}\n}}\n\n{INNER}"
    );
    assert_all_conditional(SORT_SYNC, &source);
}

// Go: a comment is not an argument, a name, or a value.

#[test]
fn a_comment_does_not_move_the_names_and_the_values_of_a_go_declaration() {
    for (imports, body, expected) in [
        (
            CHI,
            "func main() {\n\tr, /* c */ s := /* d */ chi.NewRouter(), 1\n\tr.Get(\"/x\", first)\n\t_ = s\n}",
            "chi GET /x first",
        ),
        (
            CHI,
            "func main() {\n\tr, s := chi.NewRouter(), /* d */ 1\n\tr.Get(\"/x\", first)\n\t_ = s\n}",
            "chi GET /x first",
        ),
        (
            CHI,
            "var r, /* c */ s = /* d */ chi.NewRouter(), 1\n\nfunc main() {\n\tr.Get(\"/x\", first)\n}",
            "chi GET /x first",
        ),
        (
            CHI,
            "func main() {\n\tr := (/* c */ chi.NewRouter())\n\tr.Get(\"/x\", first)\n}",
            "chi GET /x first",
        ),
        (
            CHI,
            "func routes() chi.Router {\n\tr := chi.NewRouter()\n\treturn r, /* c */ nil\n}\n\nfunc main() {\n\tr := chi.NewRouter()\n\tr.Get(\"/x\", first)\n}",
            "chi GET /x first",
        ),
        (
            "",
            "func main() {\n\tm, /* c */ s := /* d */ http.NewServeMux(), 1\n\tm.HandleFunc(\"/x\", first)\n\t_ = s\n}",
            "net/http ANY /x first",
        ),
        (
            "",
            "func main() {\n\tm, s := http.NewServeMux(), /* d */ 1\n\tm.HandleFunc(\"/x\", first)\n\t_ = s\n}",
            "net/http ANY /x first",
        ),
        (
            "",
            "var m, s = http.NewServeMux(), /* d */ 1\n\nfunc main() {\n\tm.HandleFunc(\"/x\", first)\n}",
            "net/http ANY /x first",
        ),
    ] {
        assert_eq!(go_rows(imports, body), [expected], "{body}");
    }
}

#[test]
fn a_comment_does_not_move_the_arguments_of_a_go_factory_use() {
    // The call of the factory in the other file is the second value.
    let factory = go(
        CHI,
        "func newAPI() *chi.Mux {\n\tr := chi.NewRouter()\n\tr.Get(\"/x\", first)\n\treturn r\n}",
    );
    let main = "package p\n\nimport \"net/http\"\n\nfunc main() {\n\tn, r := 1, /* c */ newAPI()\n\t_ = n\n\thttp.ListenAndServe(\":80\", r)\n}\n";
    assert_eq!(
        http_rows(Language::Go, &[("a.go", &factory), ("main.go", main)]),
        ["chi GET /x first"]
    );
}

// Go: a factory whose router a call mounts, or whose router omen cannot place.

fn unresolved_rows(files: &[(&str, &str)]) -> Vec<String> {
    let found = entries(Language::Go, files);
    for entry in &found {
        let path = entry.route.as_ref().map_or("-", |route| route.path_text());
        let reason = entry.guards_unknown_reason;
        assert_eq!(
            path.starts_with("<unresolved>"),
            reason == Some(GuardsUnknownReason::UnresolvedRouter),
            "{path}: {reason:?}"
        );
    }
    http_rows(Language::Go, files)
}

const NEW_API: &str =
    "func newAPI() *chi.Mux {\n\tr := chi.NewRouter()\n\tr.Get(\"/in\", first)\n\treturn r\n}";

fn factory_rows(body: &str) -> Vec<String> {
    let source = go(CHI, &format!("{NEW_API}\n\n{body}"));
    unresolved_rows(&[("main.go", &source)])
}

#[test]
fn the_routes_of_a_chi_factory_that_one_call_mounts_have_the_path_of_the_mount() {
    for body in [
        "func main() {\n\tapi := newAPI()\n\troot := chi.NewRouter()\n\troot.Mount(\"/api\", api)\n}",
        "func main() {\n\troot := chi.NewRouter()\n\tapi := newAPI()\n\troot.Mount(\"/api\", (api))\n}",
        "func main() {\n\troot := chi.NewRouter()\n\troot.Mount(\"/api\", newAPI())\n}",
        "func main() {\n\troot := chi.NewRouter()\n\troot.Mount(\"/api\", /* api */ newAPI())\n}",
        "func main() {\n\troot := chi.NewRouter()\n\troot.Route(\"/api\", func(s chi.Router) {\n\t\ts.Mount(\"/\", newAPI())\n\t})\n}",
        "func newRoot() *chi.Mux {\n\tr := chi.NewRouter()\n\tr.Mount(\"/api\", newAPI())\n\treturn r\n}",
        // `docs` can add a route only when it runs, and it returns.
        "func main() {\n\troot := chi.NewRouter()\n\troot.Mount(\"/api\", newAPI())\n\tif os.Getenv(\"DOCS\") != \"\" {\n\t\tdocs.Write(root)\n\t\treturn\n\t}\n}",
    ] {
        assert_eq!(factory_rows(body), ["chi GET /api/in first"], "{body}");
    }
    // A chain of mounts, with the functions in the order of the calls and in the other order.
    let version = "func newVersion() *chi.Mux {\n\tr := chi.NewRouter()\n\tr.Mount(\"/v1\", newAPI())\n\tr.Get(\"/v\", second)\n\treturn r\n}";
    let main = "func main() {\n\troot := chi.NewRouter()\n\troot.Mount(\"/api\", newVersion())\n}";
    for body in [
        format!("{version}\n\n{main}"),
        format!("{main}\n\n{version}"),
    ] {
        assert_eq!(
            factory_rows(&body),
            ["chi GET /api/v second", "chi GET /api/v1/in first"],
            "{body}"
        );
    }
}

#[test]
fn the_routes_of_a_mounted_chi_factory_have_the_guards_of_each_router() {
    let source = go(
        CHI,
        "func log(next http.Handler) http.Handler { return next }\n\nfunc newAPI() *chi.Mux {\n\tr := chi.NewRouter()\n\tr.Use(auth)\n\tr.Get(\"/in\", first)\n\treturn r\n}\n\nfunc main() {\n\troot := chi.NewRouter()\n\troot.Use(log)\n\tapi := newAPI()\n\tapi.Get(\"/own\", second)\n\troot.Mount(\"/api\", api)\n\tapi.Group(func(g chi.Router) {\n\t\tg.Get(\"/late\", third)\n\t})\n}",
    );
    let found = entries(Language::Go, &[("main.go", &source)]);
    let mut rows: Vec<String> = found
        .iter()
        .filter(|entry| entry.route.is_some())
        .map(|entry| {
            format!(
                "{} {:?} {}",
                row(entry),
                entry.guards,
                entry.guards_complete
            )
        })
        .collect();
    rows.sort();
    assert_eq!(
        rows,
        [
            "chi GET /api/in first [\"log\", \"auth\"] true",
            "chi GET /api/late third [\"log\", \"auth\"] true",
            "chi GET /api/own second [\"log\", \"auth\"] true",
        ]
    );
}

/// Each route with its guards and the reason that they are not complete.
fn guarded_rows(files: &[(&str, &str)]) -> Vec<String> {
    let mut rows: Vec<String> = entries(Language::Go, files)
        .iter()
        .filter(|entry| entry.route.is_some())
        .map(|entry| {
            let reason = entry.guards_unknown_reason;
            assert_eq!(entry.guards_complete, reason.is_none());
            format!("{} {:?} {reason:?}", row(entry), entry.guards)
        })
        .collect();
    rows.sort();
    rows
}

const BASE: &str =
    "func base() chi.Router {\n\tr := chi.NewRouter()\n\tr.Use(auth)\n\tr.Get(\"/health\", first)\n\treturn r\n}";

#[test]
fn a_caller_that_mounts_a_factory_result_gives_its_own_routes_a_place() {
    let users = "chi GET /users/list second [\"auth\"] None";
    let orders = "chi GET /orders/open third [\"auth\"] None";
    let health = "chi GET <unresolved>/health first [\"auth\"] Some(UnresolvedRouter)";
    let two = "func main() {\n\troot := chi.NewRouter()\n\tusers := base()\n\tusers.Get(\"/list\", second)\n\troot.Mount(\"/users\", users)\n\torders := base()\n\torders.Get(\"/open\", third)\n\troot.Mount(\"/orders\", orders)\n\thttp.ListenAndServe(\":1\", root)\n}";
    for body in [format!("{BASE}\n\n{two}"), format!("{two}\n\n{BASE}")] {
        let source = go(CHI, &body);
        assert_eq!(
            guarded_rows(&[("main.go", &source)]),
            [orders, users, health],
            "{body}"
        );
    }
    let one = "func main() {\n\troot := chi.NewRouter()\n\tusers := base()\n\tusers.Get(\"/list\", second)\n\troot.Mount(\"/users\", users)\n\thttp.ListenAndServe(\":1\", root)\n}";
    let source = go(CHI, &format!("{BASE}\n\n{one}"));
    // One more call, in a test file.
    let test = "package p\n\nimport \"testing\"\n\nfunc TestBase(t *testing.T) {\n\tr := base()\n\t_ = r\n}\n";
    assert_eq!(
        guarded_rows(&[("main.go", &source), ("main_test.go", test)]),
        [users, health]
    );
    // No mount gives a place to the result of the second call.
    let served = format!("{BASE}\n\n{one}\n\nfunc other() {{\n\tr := base()\n\tr.Get(\"/own\", third)\n\thttp.ListenAndServe(\":2\", r)\n}}");
    let source = go(CHI, &served);
    assert_eq!(
        guarded_rows(&[("main.go", &source)]),
        [
            users,
            health,
            "chi GET <unresolved>/own third [\"auth\"] Some(UnresolvedRouter)"
        ]
    );
    // The router that mounts the result has no place itself.
    let nested = format!("{BASE}\n\nfunc main() {{\n\touter := base()\n\tusers := base()\n\tusers.Get(\"/list\", second)\n\touter.Mount(\"/users\", users)\n\thttp.ListenAndServe(\":1\", outer)\n}}");
    let source = go(CHI, &nested);
    assert_eq!(
        guarded_rows(&[("main.go", &source)]),
        [
            health,
            "chi GET <unresolved>/users/list second [\"auth\", \"auth\"] Some(UnresolvedRouter)"
        ]
    );
}

/// The rows of a factory whose body has the registrations `own`, and of its one caller, which
/// has the statements `caller` on the result `v`.
fn joined_rows(imports: &str, make: &str, own: &str, caller: &str) -> Vec<String> {
    let kind = match imports {
        CHI => "*chi.Mux",
        ECHO => "*echo.Echo",
        GIN => "*gin.Engine",
        _ => "*mux.Router",
    };
    let body = format!(
        "func api() {kind} {{\n\tr := {make}\n\t{own}\n\treturn r\n}}\n\nfunc main() {{\n\tv := api()\n\t{caller}\n}}"
    );
    go_rows(imports, &body)
}

#[test]
fn a_caller_that_registers_a_key_of_its_factory_again_replaces_the_route() {
    let serve = "\n\thttp.ListenAndServe(\":1\", v)";
    let mount = "\n\troot := chi.NewRouter()\n\troot.Mount(\"/api\", v)";
    // The registrations of the factory, the code of the caller, and the routes that stay.
    let cases: [(&str, &str, &[&str]); 15] = [
        (
            "r.Get(\"/x\", first)",
            "v.Get(\"/x\", second)",
            &["GET @/x second"],
        ),
        // The names of the parameters are not a part of the key.
        (
            "r.Get(\"/x/{id}\", first)",
            "v.Get(\"/x/{name}\", second)",
            &["GET @/x/{name} second"],
        ),
        // `Handle` registers all methods, and `Get` only one of them.
        (
            "r.Get(\"/x\", first)",
            "v.HandleFunc(\"/x\", second)",
            &["ANY @/x second"],
        ),
        (
            "r.HandleFunc(\"/x\", first)",
            "v.Get(\"/x\", second)",
            &["ANY @/x first", "GET @/x second"],
        ),
        (
            "r.HandleFunc(\"/x\", first)",
            "v.HandleFunc(\"/x\", second)",
            &["ANY @/x second"],
        ),
        (
            "r.Get(\"/x\", first)",
            "v.Post(\"/x\", second)",
            &["GET @/x first", "POST @/x second"],
        ),
        // A route of the factory in a branch.
        (
            "if debug() {\n\t\tr.Get(\"/x\", first)\n\t}",
            "v.Get(\"/x\", second)",
            &["GET @/x second"],
        ),
        // The inline routers of the caller have the tree of the factory.
        (
            "r.With(auth).Get(\"/x\", first)",
            "v.Group(func(g chi.Router) {\n\t\tg.Get(\"/x\", second)\n\t})",
            &["GET @/x second"],
        ),
        // The caller does not always register the key.
        (
            "r.Get(\"/x\", first)",
            "if debug() {\n\t\tv.Get(\"/x\", second)\n\t}",
            &["GET @/x first", "GET @/x second"],
        ),
        (
            "r.Get(\"/x\", first)",
            "for range names() {\n\t\tv.Get(\"/x\", second)\n\t}",
            &["GET @/x first", "GET @/x second"],
        ),
        (
            "r.Get(\"/x\", first)",
            "add := func() { v.Get(\"/x\", second) }\n\t_ = add",
            &["GET @/x first", "GET @/x second"],
        ),
        (
            "r.Get(\"/x\", first)",
            "if debug() {\n\t\treturn\n\t}\n\tv.Get(\"/x\", second)",
            &["GET @/x first", "GET @/x second"],
        ),
        // `Mount` registers its handler on the pattern for all methods.
        (
            "r.Get(\"/x\", first)",
            "s := chi.NewRouter()\n\ts.Get(\"/in\", second)\n\tv.Mount(\"/x\", s)",
            &["GET @/x/in second"],
        ),
        // The router below a mount of the factory has a tree of its own.
        (
            "s := chi.NewRouter()\n\ts.Get(\"/x\", first)\n\tr.Mount(\"/in\", s)",
            "v.Get(\"/x\", second)",
            &["GET @/in/x first", "GET @/x second"],
        ),
        // chi still sends the longer paths to the mounted router.
        (
            "s := chi.NewRouter()\n\ts.Get(\"/x\", first)\n\tr.Mount(\"/in\", s)",
            "v.Get(\"/in\", second)",
            &["GET @/in second", "GET @/in/x first"],
        ),
    ];
    for (own, caller, expected) in cases {
        for (place, prefix) in [(serve, ""), (mount, "/api")] {
            let caller = format!("{caller}{place}");
            let expected: Vec<String> = expected
                .iter()
                .map(|row| format!("chi {}", row.replace('@', prefix)))
                .collect();
            assert_eq!(
                joined_rows(CHI, "chi.NewRouter()", own, &caller),
                expected,
                "{own} | {caller}"
            );
        }
    }
}

#[test]
fn a_caller_and_a_factory_follow_the_rule_of_their_library_for_one_key() {
    // echo v4.13.4 `node.addMethod` keeps the last handler of a method and a path.
    let make = "echo.New()";
    for (own, caller, expected) in [
        (
            "r.GET(\"/x\", show)",
            "v.GET(\"/x\", list)",
            vec!["echo GET /x list"],
        ),
        (
            "r.GET(\"/a/:id\", show)",
            "g := v.Group(\"/a\")\n\tg.GET(\"/:name\", list)",
            vec!["echo GET /a/:name list"],
        ),
        (
            "r.GET(\"/x\", show)",
            "v.POST(\"/x\", list)",
            vec!["echo GET /x show", "echo POST /x list"],
        ),
        (
            "r.GET(\"/x\", show)",
            "if debug() {\n\t\tv.GET(\"/x\", list)\n\t}",
            vec!["echo GET /x list", "echo GET /x show"],
        ),
    ] {
        let caller = format!(
            "{caller}\n}}\n\nfunc show(c echo.Context) error {{ return nil }}\n\nfunc list(c echo.Context) error {{ return nil"
        );
        assert_eq!(
            joined_rows(ECHO, make, own, &caller),
            expected,
            "{own} | {caller}"
        );
    }
    // gorilla/mux v1.8.1 `Router.Match` gives a request to the first route that matches.
    let make = "mux.NewRouter()";
    for (own, caller, expected) in [
        (
            "r.HandleFunc(\"/x\", first)",
            "v.HandleFunc(\"/x\", second)",
            vec!["gorilla/mux ANY /x first"],
        ),
        (
            "r.HandleFunc(\"/x/{id}\", first)",
            "v.HandleFunc(\"/x/{name}\", second).Methods(\"GET\")",
            vec!["gorilla/mux ANY /x/{id} first"],
        ),
        (
            "r.HandleFunc(\"/x/{id:[0-9]+}\", first)",
            "v.HandleFunc(\"/x/{id:[a-z]+}\", second)",
            vec![
                "gorilla/mux ANY /x/{id:[0-9]+} first",
                "gorilla/mux ANY /x/{id:[a-z]+} second",
            ],
        ),
        (
            "r.HandleFunc(\"/a/x\", first)",
            "s := v.PathPrefix(\"/a\").Subrouter()\n\ts.HandleFunc(\"/x\", second)",
            vec!["gorilla/mux ANY /a/x first"],
        ),
        // The route of the factory has fewer methods, a matcher, a branch, or a path that ends.
        (
            "r.HandleFunc(\"/x\", first).Methods(\"GET\")",
            "v.HandleFunc(\"/x\", second)",
            vec!["gorilla/mux ANY /x second", "gorilla/mux GET /x first"],
        ),
        (
            "r.HandleFunc(\"/x\", first).Headers(\"A\", \"b\")",
            "v.HandleFunc(\"/x\", second)",
            vec!["gorilla/mux ANY /x first", "gorilla/mux ANY /x second"],
        ),
        (
            "if debug() {\n\t\tr.HandleFunc(\"/x\", first)\n\t}",
            "v.HandleFunc(\"/x\", second)",
            vec!["gorilla/mux ANY /x first", "gorilla/mux ANY /x second"],
        ),
        (
            "r.HandleFunc(\"/x\", first)",
            "v.PathPrefix(\"/x\").HandlerFunc(second)",
            vec!["gorilla/mux ANY /x first", "gorilla/mux ANY /x second"],
        ),
        (
            "r.PathPrefix(\"/x\").HandlerFunc(first)",
            "v.HandleFunc(\"/x\", second)",
            vec!["gorilla/mux ANY /x first"],
        ),
        // A route of the caller in a branch comes after the route of the factory too.
        (
            "r.HandleFunc(\"/x\", first)",
            "if debug() {\n\t\tv.HandleFunc(\"/x\", second)\n\t}",
            vec!["gorilla/mux ANY /x first"],
        ),
    ] {
        assert_eq!(
            joined_rows(MUX, make, own, caller),
            expected,
            "{own} | {caller}"
        );
    }
    // gin panics on a second registration, so no request proves which of the two routes stays.
    assert_eq!(
        joined_rows(GIN, "gin.New()", "r.GET(\"/x\", nil)", "v.GET(\"/x\", nil)"),
        ["gin GET /x -", "gin GET /x -"]
    );
}

#[test]
fn a_factory_with_another_use_keeps_the_route_that_one_caller_replaces() {
    // The other file serves the routes of the factory without the route of `main`.
    let main = go(
        CHI,
        &format!("{NEW_API}\n\nfunc main() {{\n\tapi := newAPI()\n\tapi.Get(\"/in\", second)\n\thttp.ListenAndServe(\":1\", api)\n}}"),
    );
    let other = "package p\n\nimport \"net/http\"\n\nfunc other() {\n\thttp.ListenAndServe(\":2\", newAPI())\n}\n";
    assert_eq!(
        http_rows(Language::Go, &[("main.go", &main), ("other.go", other)]),
        ["chi GET /in first", "chi GET /in second"]
    );
}

#[test]
fn parentheses_around_a_factory_call_do_not_change_its_use() {
    let wrap = |call: &str| {
        let count = crate::parser::deep::DEPTH;
        format!("{}{call}{}", "(".repeat(count), ")".repeat(count))
    };
    let call = wrap("newAPI()");
    for (body, expected) in [
        (
            format!("func main() {{\n\troot := chi.NewRouter()\n\troot.Mount(\"/api\", {call})\n}}"),
            "chi GET /api/in first",
        ),
        (
            format!("func main() {{\n\troot := chi.NewRouter()\n\tn, api := 1, {call}\n\troot.Mount(\"/api\", {})\n\t_ = n\n}}", wrap("api")),
            "chi GET /api/in first",
        ),
        (
            format!("func main() {{\n\thttp.ListenAndServe(\":1\", {call})\n}}"),
            "chi GET /in first",
        ),
        (
            format!("func main() {{\n\ts := &http.Server{{Handler: {call}}}\n\ts.ListenAndServe()\n}}"),
            "chi GET /in first",
        ),
        (
            format!("func main() {{\n\thold({call})\n}}\n\nfunc hold(h http.Handler) {{}}"),
            "chi GET <unresolved>/in first",
        ),
        (
            format!("var api http.Handler\n\nfunc main() {{\n\tapi = {call}\n}}"),
            "chi GET <unresolved>/in first",
        ),
    ] {
        assert_eq!(factory_rows(&body), [expected], "{}", body.replace(['(', ')'], ""));
    }
}

/// The time of the search for the entry points of a file whose references have targets.
fn resolved_time(body: &str) -> std::time::Duration {
    let source = go(CHI, &format!("{NEW_API}\n\n{body}"));
    entries_timed(Language::Go, &[("main.go", &source)], true).1
}

#[test]
#[ignore = "timing: run in release"]
fn timing_parentheses_around_a_factory_call_cost_linear_time() {
    assert_scales_linearly("parentheses around a factory call", 5_000, |size| {
        resolved_time(&format!(
            "func main() {{\n\troot := chi.NewRouter()\n\troot.Mount(\"/api\", {}newAPI(){})\n}}",
            "(".repeat(size),
            ")".repeat(size)
        ))
    });
}

#[test]
#[ignore = "timing: run in release"]
fn timing_factory_calls_inside_each_other_cost_linear_time() {
    assert_scales_linearly("nested factory calls", 1_000, |size| {
        resolved_time(&format!(
            "func main() {{\n\t_ = {}nil{}\n}}",
            "newAPI(".repeat(size),
            ")".repeat(size)
        ))
    });
}

#[test]
#[ignore = "timing: run in release"]
fn timing_factory_calls_in_deep_literals_cost_linear_time() {
    assert_scales_linearly("factory calls in deep literals", 1_000, |size| {
        resolved_time(&format!(
            "func main() {{\n\t_ = []any{{{}1{}}}\n}}",
            "{newAPI(), ".repeat(size),
            "}".repeat(size)
        ))
    });
}

#[test]
#[ignore = "timing: run in release"]
fn timing_factory_calls_in_one_list_cost_linear_time() {
    assert_scales_linearly("factory calls in one list", 1_000, |size| {
        let names: Vec<String> = (0..size).map(|index| format!("a{index}")).collect();
        resolved_time(&format!(
            "func main() {{\n\t{} := {}\n}}",
            names.join(", "),
            vec!["newAPI()"; size].join(", ")
        ))
    });
}

#[test]
#[ignore = "timing: run in release"]
fn timing_a_long_chain_of_selectors_in_a_method_costs_linear_time() {
    assert_scales_linearly("chain of selectors", 5_000, |size| {
        resolved_time(&format!(
            "type server struct {{ router *chi.Mux }}\n\nfunc (s *server) Get(path string, handler http.HandlerFunc) {{\n\ts.router.Get(path, handler)\n\t_ = s{}\n}}",
            ".a".repeat(size)
        ))
    });
}

#[test]
fn the_routes_of_a_factory_with_more_than_one_place_have_no_resolved_path() {
    for body in [
        // Two calls, two mounts, and a mount and a server.
        "func main() {\n\troot := chi.NewRouter()\n\troot.Mount(\"/v1\", newAPI())\n\troot.Mount(\"/v2\", newAPI())\n}",
        "func main() {\n\troot := chi.NewRouter()\n\tapi := newAPI()\n\troot.Mount(\"/v1\", api)\n\troot.Mount(\"/v2\", api)\n}",
        "func main() {\n\troot := chi.NewRouter()\n\troot.Mount(\"/v1\", newAPI())\n\thttp.ListenAndServe(\":80\", newAPI())\n}",
        "func main() {\n\troot := chi.NewRouter()\n\tapi := newAPI()\n\troot.Mount(\"/v1\", api)\n\thold(api)\n}\n\nfunc hold(h http.Handler) {}",
        // The parent or the prefix is not known.
        "func mount(root chi.Router) {\n\troot.Mount(\"/api\", newAPI())\n}\n\nfunc main() { mount(chi.NewRouter()) }",
        "func main() {\n\troot := chi.NewRouter()\n\troot.Mount(prefix(), newAPI())\n}\n\nfunc prefix() string { return \"/x\" }",
        "func main() {\n\troot := chi.NewRouter()\n\troot.Mount(\"/api\", newAPI())\n\tadd(root)\n}\n\nfunc add(r chi.Router) {}",
        "func main() {\n\troot := other()\n\troot.Mount(\"/api\", newAPI())\n}\n\nfunc other() interface{ Mount(string, http.Handler) } { return nil }",
        "func main() {\n\thttp.Handle(\"/\", newAPI())\n}",
        "func main() {\n\tapi := newAPI()\n\thttp.HandleFunc(\"/\", api.ServeHTTP)\n}",
        "func main() {\n\tmake := newAPI\n\troot := chi.NewRouter()\n\troot.Mount(\"/api\", make())\n}",
        "func wrap() http.Handler { return newAPI() }",
    ] {
        let rows = factory_rows(body);
        assert!(
            rows.contains(&"chi GET <unresolved>/in first".to_string()),
            "{body}: {rows:?}"
        );
        assert!(!rows.contains(&"chi GET /in first".to_string()), "{body}: {rows:?}");
    }
}

#[test]
fn a_mount_in_another_file_gives_the_routes_of_the_factory_without_a_resolved_path() {
    let api = go(CHI, NEW_API);
    let main = "package p\n\nimport \"github.com/go-chi/chi/v5\"\n\nfunc main() {\n\troot := chi.NewRouter()\n\troot.Mount(\"/api\", newAPI())\n}\n";
    assert_eq!(
        unresolved_rows(&[("api.go", &api), ("main.go", main)]),
        ["chi GET <unresolved>/in first"]
    );
    // One mount in the file of the factory and one in another file.
    let both = go(
        CHI,
        &format!("{NEW_API}\n\nfunc local() {{\n\troot := chi.NewRouter()\n\troot.Mount(\"/local\", newAPI())\n}}"),
    );
    assert_eq!(
        unresolved_rows(&[("api.go", &both), ("main.go", main)]),
        ["chi GET <unresolved>/in first"]
    );
}

#[test]
fn a_factory_of_each_library_that_omen_cannot_place_gives_its_routes() {
    for (imports, body, expected) in [
        (
            ECHO,
            "func newAPI() *echo.Echo {\n\te := echo.New()\n\te.GET(\"/in\", nil)\n\treturn e\n}\n\nfunc main() { hold(newAPI()) }\n\nfunc hold(any) {}",
            "echo GET <unresolved>/in -",
        ),
        (
            GIN,
            "func newAPI() *gin.Engine {\n\tg := gin.New()\n\tg.GET(\"/in\", nil)\n\treturn g\n}\n\nfunc main() { hold(newAPI()) }\n\nfunc hold(any) {}",
            "gin GET <unresolved>/in -",
        ),
        (
            MUX,
            "func newAPI() *mux.Router {\n\tr := mux.NewRouter()\n\tr.HandleFunc(\"/in\", first)\n\treturn r\n}\n\nfunc main() { hold(newAPI()) }\n\nfunc hold(any) {}",
            "gorilla/mux ANY <unresolved>/in first",
        ),
        (
            CHI,
            "func newAPI() *chi.Mux {\n\tr := chi.NewRouter()\n\tr.Get(\"/in\", first)\n\treturn r\n}\n\nfunc main() { hold(newAPI()) }\n\nfunc hold(any) {}",
            "chi GET <unresolved>/in first",
        ),
    ] {
        let source = go(imports, body);
        assert_eq!(unresolved_rows(&[("main.go", &source)]), [expected]);
    }
}

#[test]
fn a_chi_factory_that_returns_a_sub_router_gives_its_routes_and_the_routes_of_the_caller() {
    let main = "func main() {\n\ta := outer()\n\ta.Get(\"/r\", first)\n}";
    for outer in [
        "func outer() chi.Router {\n\tr := chi.NewRouter()\n\treturn r.Route(\"/sub\", func(s chi.Router) {\n\t\ts.Get(\"/in\", first)\n\t})\n}",
        "func outer() chi.Router {\n\tr := inner()\n\treturn r.Route(\"/sub\", func(s chi.Router) {\n\t\ts.Get(\"/in\", first)\n\t})\n}\n\nfunc inner() chi.Router {\n\treturn chi.NewRouter()\n}",
        "func outer() chi.Router {\n\tr := chi.NewRouter()\n\ts := chi.NewRouter()\n\ts.Get(\"/in\", first)\n\tr.Mount(\"/sub\", s)\n\treturn s\n}",
        "func outer() chi.Router {\n\tr := chi.NewRouter()\n\treturn r.Route(\"/sub\", func(s chi.Router) {\n\t\ts.Get(\"/in\", first)\n\t}).With(auth)\n}",
    ] {
        for body in [format!("{outer}\n\n{main}"), format!("{main}\n\n{outer}")] {
            let source = go(CHI, &body);
            assert_eq!(
                unresolved_rows(&[("main.go", &source)]),
                [
                    "chi GET <unresolved>/in first",
                    "chi GET <unresolved>/r first"
                ],
                "{body}"
            );
        }
    }
    // The factory has no route of its own.
    let source = go(CHI, &format!("func outer() chi.Router {{\n\tr := chi.NewRouter()\n\treturn r.Route(\"/sub\", func(s chi.Router) {{}})\n}}\n\n{main}"));
    assert_eq!(
        unresolved_rows(&[("main.go", &source)]),
        ["chi GET <unresolved>/r first"]
    );
}

#[test]
fn a_chi_sub_router_that_a_factory_returns_does_not_have_the_guards_of_its_parent() {
    // `Route` gives the sub-router, which does not run the middleware of `r`.
    let source = go(CHI, "func log(next http.Handler) http.Handler { return next }\n\nfunc outer() chi.Router {\n\tr := chi.NewRouter()\n\tr.Use(log)\n\treturn r.Route(\"/sub\", func(s chi.Router) {\n\t\ts.Use(auth)\n\t\ts.Get(\"/in\", first)\n\t})\n}\n\nfunc main() {\n\ta := outer()\n\ta.Get(\"/r\", first)\n}");
    let found: Vec<EntryPoint> = entries(Language::Go, &[("main.go", &source)])
        .into_iter()
        .filter(|entry| entry.route.is_some())
        .collect();
    assert_eq!(found.len(), 2);
    for entry in found {
        assert_eq!(entry.guards, ["auth"], "{}", row(&entry));
        assert!(!entry.guards_complete);
    }
}

/// `count` factories, each of which returns the router of the next one, and a caller that
/// registers `/x` on the router of the first. `step` is the body of a factory, with `NEXT` in
/// place of the call of the next one.
fn factory_chain(count: usize, step: &str, last: &str) -> String {
    let mut body = String::from("func main() {\n\ta := f0()\n\ta.Get(\"/x\", first)\n}\n\n");
    for index in 0..count {
        let step = step.replace("NEXT", &format!("f{}()", index + 1));
        writeln!(body, "func f{index}() chi.Router {{\n{step}\n}}\n").unwrap();
    }
    writeln!(body, "func f{count}() chi.Router {{\n{last}\n}}").unwrap();
    body
}

#[test]
fn a_chain_of_chi_factories_of_any_length_gives_the_route_of_the_caller() {
    for count in [998, 999, 1_000, 2_500] {
        for (step, last) in [
            (
                "\tr := NEXT\n\treturn r",
                "\tr := chi.NewRouter()\n\treturn r",
            ),
            ("\treturn (NEXT)", "\treturn chi.NewRouter()"),
        ] {
            let body = factory_chain(count, step, last);
            assert_eq!(go_rows(CHI, &body), ["chi GET /x first"], "{count} {step}");
        }
    }
    // The guard of the last factory reaches the caller.
    let body = factory_chain(
        1_500,
        "\treturn NEXT",
        "\tr := chi.NewRouter()\n\tr.Use(auth)\n\treturn r",
    );
    let entry = only_rows(CHI, &body)
        .into_iter()
        .find(|entry| entry.framework == "chi")
        .expect("the route of the caller");
    assert_eq!(row(&entry), "chi GET /x first");
    assert_eq!(entry.guards, ["auth"]);
    assert!(entry.guards_complete);
}

#[test]
fn a_cycle_of_factories_gives_no_router_at_each_length() {
    // Each factory calls the next one, and the last one calls the first one or a factory in the
    // middle. No call returns, so no route exists.
    for count in [2, 1_100, 2_500] {
        for back in [0, count / 2] {
            let last = format!("\treturn f{back}()");
            let body = factory_chain(count, "\tr := NEXT\n\treturn r", &last);
            assert_eq!(go_rows(CHI, &body), Vec::<String>::new(), "{count} {back}");
        }
    }
}

#[test]
fn a_long_chain_of_parentheses_or_method_calls_gives_its_route() {
    let count = 1_500;
    let nested = format!(
        "func main() {{\n\tr := {}chi.NewRouter(){}\n\tr.Get(\"/x\", first)\n}}",
        "(".repeat(count),
        ")".repeat(count)
    );
    assert_eq!(go_rows(CHI, &nested), ["chi GET /x first"]);
    let with = format!(
        "func main() {{\n\tr := chi.NewRouter()\n\tr{}.Get(\"/x\", first)\n}}",
        ".With()".repeat(count)
    );
    assert_eq!(go_rows(CHI, &with), ["chi GET /x first"]);
    let mux = format!(
        "func main() {{\n\tr := mux.NewRouter()\n\ts := r{}\n\ts.HandleFunc(\"/x\", first)\n}}",
        ".PathPrefix(\"/a\").Subrouter()".repeat(count)
    );
    assert_eq!(
        go_rows(MUX, &mux),
        [format!("gorilla/mux ANY {}/x first", "/a".repeat(count))]
    );
}

#[test]
#[ignore = "timing: run in release"]
fn timing_a_chain_of_chi_factories_costs_linear_time() {
    assert_scales_linearly("chain of factories", 2_000, |size| {
        let body = factory_chain(size, "\tr := NEXT\n\treturn r", "\treturn chi.NewRouter()");
        search_time(Language::Go, "main.go", &go(CHI, &body))
    });
}

#[test]
#[ignore = "timing: run in release"]
fn timing_a_chain_of_factories_that_each_add_a_prefix_costs_linear_time() {
    assert_scales_linearly("chain of prefixes", 2_000, |size| {
        let mut body = String::new();
        for index in 0..size {
            writeln!(
                body,
                "func f{index}() *gin.RouterGroup {{\n\treturn f{}().Group(\"/a\")\n}}\n",
                index + 1
            )
            .unwrap();
        }
        writeln!(
            body,
            "func f{size}() *gin.RouterGroup {{\n\treturn gin.New().Group(\"/a\")\n}}"
        )
        .unwrap();
        search_time(Language::Go, "main.go", &go(GIN, &body))
    });
}

#[test]
#[ignore = "timing: run in release"]
fn timing_a_chain_of_mounted_factories_costs_linear_time() {
    assert_scales_linearly("chain of mounted factories", 2_000, |size| {
        let mut body = String::new();
        for index in 0..size {
            writeln!(
                body,
                "func f{index}() chi.Router {{\n\tr := chi.NewRouter()\n\tr.Mount(\"/\", f{}())\n\treturn r\n}}\n",
                index + 1
            )
            .unwrap();
        }
        writeln!(
            body,
            "func f{size}() chi.Router {{\n\tr := chi.NewRouter()\n\tr.Get(\"/x\", first)\n\treturn r\n}}"
        )
        .unwrap();
        search_time(Language::Go, "main.go", &go(CHI, &body))
    });
}

// Go: a `defer` in a handler literal runs at the time of a request.

/// The guard state of the route `/home` of `setup`, with a guard that a function of the file
/// adds.
fn assert_state_with_literal(imports: &str, make: &str, literal: &str, home: &str, complete: bool) {
    let body = format!("var app = {make}\n\nfunc done() func() {{ return func() {{}} }}\n\nfunc main() {{\n\tsetup()\n\tapp.Use(auth)\n\t{home}\n}}\n\nfunc setup() {{\n\t{literal}\n}}");
    let found: Vec<EntryPoint> = only_rows(imports, &body)
        .into_iter()
        .filter(|entry| {
            entry
                .route
                .as_ref()
                .is_some_and(|route| route.path_text() == "/home")
        })
        .collect();
    assert_eq!(found.len(), 1, "{body}");
    assert_eq!(found[0].guards, ["auth"], "{body}");
    assert_eq!(found[0].guards_complete, complete, "{body}");
    assert_eq!(
        found[0].guards_unknown_reason,
        (!complete).then_some(GuardsUnknownReason::ConditionalMiddleware),
        "{body}"
    );
}

const HTTP_LITERAL: &str =
    "func(w http.ResponseWriter, req *http.Request) {\n\t\tdefer done()()\n\t\thttp.NotFound(w, req)\n\t}";
const GIN_LITERAL: &str = "func(c *gin.Context) {\n\t\tdefer done()()\n\t\tc.Abort()\n\t}";
const ECHO_LITERAL: &str =
    "func(c echo.Context) error {\n\t\tdefer done()()\n\t\treturn c.NoContent(204)\n\t}";

#[test]
fn a_defer_in_a_go_handler_literal_does_not_make_the_guards_conditional() {
    let http = |form: &str| form.replace('@', HTTP_LITERAL);
    let gin = |form: &str| form.replace('@', GIN_LITERAL);
    let echo = |form: &str| form.replace('@', ECHO_LITERAL);
    let mut cases: Vec<(&str, &str, String, &str)> = Vec::new();
    for form in [
        "app.NotFound(@)",
        "app.MethodNotAllowed(@)",
        "app.Get(\"/a\", @)",
        "app.Get(\"/a\", (@))",
        "app.HandleFunc(\"/a\", /* c */ @)",
        "app.MethodFunc(\"GET\", \"/a\", @)",
        "app.Handle(\"/a\", http.HandlerFunc(@))",
        "_ = http.HandlerFunc(@)",
        "app.Group(func(r chi.Router) { r.Post(\"/a\", @) })",
        "http.HandleFunc(\"/a\", @)",
        "mux := http.NewServeMux(); mux.HandleFunc(\"/a\", @)",
        "layer := func(next http.Handler) http.Handler { return http.HandlerFunc(@) }; _ = layer",
    ] {
        cases.push((
            CHI,
            "chi.NewRouter()",
            http(form),
            "app.Get(\"/home\", first)",
        ));
    }
    for form in [
        "app.GET(\"/a\", @)",
        "app.Any(\"/a\", @)",
        "app.Handle(\"GET\", \"/a\", @)",
        "app.Match([]string{\"GET\"}, \"/a\", @)",
        "app.NoRoute(@)",
        "app.NoMethod(@)",
        "app.GET(\"/a\", gin.WrapF(HTTP))",
    ] {
        let literal = gin(form).replace("HTTP", HTTP_LITERAL);
        cases.push((GIN, "gin.New()", literal, "app.GET(\"/home\", first)"));
    }
    for form in [
        "app.GET(\"/a\", @)",
        "app.Any(\"/a\", @)",
        "app.Add(\"GET\", \"/a\", @)",
        "app.Match([]string{\"GET\"}, \"/a\", @)",
        "app.RouteNotFound(\"/a\", @)",
    ] {
        cases.push((ECHO, "echo.New()", echo(form), "app.GET(\"/home\", first)"));
    }
    for form in [
        "app.HandleFunc(\"/a\", @)",
        "app.Path(\"/a\").HandlerFunc(@)",
        "app.Path(\"/a\").Methods(\"GET\").Handler(http.HandlerFunc(@))",
        "app.NotFoundHandler = http.HandlerFunc(@)",
    ] {
        cases.push((
            MUX,
            "mux.NewRouter()",
            http(form),
            "app.HandleFunc(\"/home\", first)",
        ));
    }
    for (imports, make, literal, home) in cases {
        assert_state_with_literal(imports, make, &literal, home, true);
    }
}

#[test]
fn a_defer_in_a_go_literal_that_runs_during_the_setup_keeps_the_guards_conditional() {
    let http = |form: &str| form.replace('@', HTTP_LITERAL);
    for form in [
        // chi runs these literals at once.
        "app.Route(\"/a\", func(r chi.Router) {\n\t\tdefer done()()\n\t\tr.Get(\"/b\", first)\n\t\thttp.CanonicalHeaderKey(\"a\")\n\t})".to_string(),
        "app.Group(func(r chi.Router) {\n\t\tdefer done()()\n\t\tr.Get(\"/b\", first)\n\t\thttp.CanonicalHeaderKey(\"a\")\n\t})".to_string(),
        // The code calls these literals.
        http("http.HandlerFunc(@)(nil, nil)"),
        http("http.HandlerFunc(@).ServeHTTP(nil, nil)"),
        http("(http.HandlerFunc(@)).ServeHTTP(nil, nil)"),
        http("@(nil, nil)"),
        http("each(@)"),
        // The parameters are not the parameters of a handler.
        "app.Get(\"/a\", func(w http.ResponseWriter) {\n\t\tdefer done()()\n\t\thttp.CanonicalHeaderKey(\"a\")\n\t})".to_string(),
        // The code of the setup after the `defer` runs during the setup.
        http("defer done()(); app.NotFound(@); http.CanonicalHeaderKey(\"a\")"),
    ] {
        let body = format!("{form}\n}}\n\nfunc each(f func(http.ResponseWriter, *http.Request)) {{\n\tf(nil, nil)");
        assert_state_with_literal(
            CHI,
            "chi.NewRouter()",
            &body,
            "app.Get(\"/home\", first)",
            false,
        );
    }
}

#[test]
fn a_router_that_a_handler_literal_makes_after_a_recovering_defer_has_a_conditional_guard() {
    let entry = only_rows(
        CHI,
        "func main() {\n\thttp.HandleFunc(\"/\", func(w http.ResponseWriter, req *http.Request) {\n\t\tdefer func() { recover() }()\n\t\tr := chi.NewRouter()\n\t\tr.Use(auth)\n\t\tr.Get(\"/in\", first)\n\t\tr.ServeHTTP(w, req)\n\t})\n}",
    )
    .into_iter()
    .find(|entry| entry.framework == "chi")
    .expect("the route of the literal");
    assert_conditional_guard(&entry);
}
