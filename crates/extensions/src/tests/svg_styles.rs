use super::*;

fn document(body: &str) -> String {
    format!(r#"<svg xmlns="http://www.w3.org/2000/svg" width="40" height="40">{body}</svg>"#)
}

fn opened(document: &str) -> Result<Box<dyn crate::VisualSource>, ExtensionError> {
    Registry::with_defaults().open(
        &ProviderSource::Svg,
        Some(document.as_bytes().into()),
        Arc::new(NoResources),
    )
}

fn drawn(document: &str) -> (Vec<u8>, Vec<String>) {
    let mut source = opened(document).expect(document);
    let frame = source.render(ms(0), (0, 0)).expect("draws");
    let found = source.report().diagnostics.iter().map(|diagnostic| {
        let Diagnostic::UnsupportedFeature { feature, .. } = diagnostic else {
            panic!("{diagnostic:?}");
        };
        feature.clone()
    });
    let found = found.collect();
    (frame.pixels.rgba8().expect("rgba8").to_vec(), found)
}

fn assert_drawn_as(new: &str, old: &str) {
    let (seen, found) = drawn(new);
    assert_eq!(found, Vec::<String>::new(), "{new}");
    let (expected, _) = drawn(old);
    assert!(expected.iter().any(|&byte| byte != 0), "{old} draws");
    assert!(seen == expected, "{new} is not drawn as {old}");
}

const BOX: &str = r#"x="5" y="5" width="20" height="10""#;

#[test]
fn an_svg_reads_the_colors_of_css_color_4_that_stay_in_srgb() {
    for (new, old) in [
        ("rgb(255 0 0 / 50%)", "rgba(255,0,0,.5)"),
        ("rgb(100% 50% 0% / .25)", "rgba(100%,50%,0%,.25)"),
        ("rgba(0, 128, 255, 25%)", "rgba(0,128,255,.25)"),
        ("rgb(none 300 -5)", "rgb(0,255,0)"),
        ("RGB(1e2 2.5e1 0 / 1)", "rgb(100,25,0)"),
        ("hsl(120deg 100% 50%)", "hsl(120,100%,50%)"),
        ("hsl(0.5turn 60% 40% / 50%)", "hsla(180,60%,40%,.5)"),
        ("hsl(-100grad, 60%, 40%)", "hsl(270,60%,40%)"),
        ("hsla(3.14159265rad 60 40)", "hsl(180,60%,40%)"),
        ("hwb(0 0% 0%)", "#f00"),
        ("hwb(90deg 20% 40%)", "#669933"),
        ("hwb(200 80% 80% / 50%)", "rgba(128,128,128,.5)"),
        ("rebeccapurple", "#663399"),
        ("RebeccaPurple", "#663399"),
    ] {
        let old = document(&format!(r#"<rect {BOX} fill="{old}"/>"#));
        for body in [
            format!(r#"<rect {BOX} fill="{new}"/>"#),
            format!(r#"<rect {BOX} style="stroke:none;fill:{new};opacity:1"/>"#),
            format!(
                "<style>rect {{ fill: {new} !important }}</style><rect {BOX} style='fill:red'/>"
            ),
            format!("<style><![CDATA[g > rect{{fill:{new}}}]]></style><g><rect {BOX}/></g>"),
            format!(r#"<g color="{new}"><rect {BOX} fill="currentColor"/></g>"#),
        ] {
            assert_drawn_as(&document(&body), &old);
        }
    }
    let shadow = |color: &str| {
        document(&format!(
            r#"<rect {BOX} filter="drop-shadow(2px 2px 1px {color})" fill="red"/>"#
        ))
    };
    assert_drawn_as(&shadow("rgb(0 0 255 / 50%)"), &shadow("#0000ff80"));
    let styled = r#"<rect x="5" y="5" width="20" height="10" style="filter:drop-shadow(2px 2px 1px rgba(0,0,255,.5));fill:red"/>"#;
    assert_drawn_as(&document(styled), &shadow("#0000ff80"));
}

#[test]
fn an_svg_reads_the_variables_its_root_sets_once() {
    let red = document(&format!(r#"<rect {BOX} fill="red"/>"#));
    for new in [
        format!(r#"<style>:root{{--a:red}}</style><rect {BOX} fill="var(--a)"/>"#),
        format!(
            r"<style>svg{{--a:red;stroke:none}} rect{{fill:var( --a , blue)}}</style><rect {BOX}/>"
        ),
        format!(r#"<style>.k{{--none:1;fill:red}}</style><rect class="k" {BOX}/>"#),
        format!(r#"<rect {BOX} style="fill:var(--b, red)"/>"#),
        format!(r#"<rect {BOX} style="fill:var(--b, var(--c, red))"/>"#),
        format!(
            r#"<style>:root{{--r:255;--a:rgb(var(--r) 0 0 / var(--o, 1))}}</style><rect {BOX} style="fill:var(--a)"/>"#
        ),
        format!(
            r#"<style>:root,.x{{--b:var(--a);--a:red}}</style><style>*{{--a:red}}</style><rect {BOX} fill="var(--b)"/>"#
        ),
        format!(
            r#"<style>:root{{--a:red}}@media (prefers-color-scheme:dark){{:root{{--a:blue}}}}</style><rect {BOX} fill="var(--a)"/>"#
        ),
        format!(
            r#"<style>:root{{--g:url(#p)}}</style><linearGradient id="p"><stop stop-color="var(--c,red)"/></linearGradient><rect {BOX} fill="var(--g)"/>"#
        ),
        format!(
            r#"<style>:root{{--w:0}}</style><rect {BOX} fill="red" stroke="blue" stroke-width="var(--w)"/>"#
        ),
    ] {
        assert_drawn_as(&document(&new), &red);
    }
    let on_root = red.replace("<svg ", "<svg style='--a:red' ");
    assert_drawn_as(
        &on_root.replace(r#"fill="red""#, r#"fill="var(--a)""#),
        &red,
    );
}

#[test]
fn a_variable_of_an_svg_without_one_clear_value_is_reported() {
    for (body, feature) in [
        (
            "<style>:root{--a:red} g{--a:blue}</style><rect width='9' height='9' fill='var(--a)'/>",
            "CSS variables",
        ),
        (
            "<style>g{--a:blue}</style><rect width='9' height='9' fill='var(--a)'/>",
            "CSS variables",
        ),
        (
            "<style>:root{--a:var(--b);--b:var(--a)}</style><rect width='9' height='9' fill='var(--a)'/>",
            "CSS variables",
        ),
        (
            "<rect width='9' height='9' fill='var(--a)'/>",
            "CSS variables",
        ),
        (
            "<style>:root{--a:oklch(1 0 0)}</style><rect width='9' height='9' fill='var(--a)'/>",
            "lab, lch, oklab and oklch colors",
        ),
    ] {
        assert_eq!(drawn(&document(body)).1, [feature], "{body}");
    }
}

#[test]
fn variables_of_an_svg_that_grow_are_held_to_a_value_and_the_text_budget() {
    use std::fmt::Write as _;
    let mut doubling = "<style>:root{--a0:red".to_owned();
    for at in 1..32 {
        let _ = write!(doubling, ";--a{at}:var(--a{0}) var(--a{0})", at - 1);
    }
    doubling.push_str("}</style><rect width='9' height='9' fill='var(--a31)'/>");
    assert_eq!(drawn(&document(&doubling)).1, ["CSS variables"]);

    let long = "a".repeat(4_000);
    let mut wide = format!("<style>:root{{--a:{long}}}</style>");
    for _ in 0..20_000 {
        wide.push_str("<g class='var(--a)' fill='var(--a)'/>");
    }
    assert!(matches!(
        opened(&document(&wide)),
        Err(ExtensionError::Budget(_))
    ));
}

#[test]
fn an_svg_reads_css_transforms_with_units() {
    for (new, old) in [
        (
            "translate(10px, 5px) rotate(90deg)",
            "translate(10 5) rotate(90)",
        ),
        ("translate(0.1in)", "translate(9.6)"),
        ("translateX(3px) translateY(4px)", "translate(3 4)"),
        (
            "translate3d(3px, 4px, 0) scale(1.5)",
            "translate(3 4) scale(1.5)",
        ),
        ("scale(50%, 200%)", "scale(.5 2)"),
        ("scaleX(.5)scaleY(1.5)", "scale(.5 1.5)"),
        ("rotate(0.05turn)", "rotate(18)"),
        ("rotateZ(20grad)", "rotate(18)"),
        ("skew(20deg)", "skewX(20)"),
        ("skewY(20deg)", "skewY(20)"),
        ("translateZ(0) matrix(1, 0, 0, 1, 2, 3)", "translate(2 3)"),
    ] {
        let old = document(&format!(r#"<rect {BOX} transform="{old}"/>"#));
        let new = document(&format!(r#"<rect {BOX} style="transform: {new}"/>"#));
        assert_drawn_as(&new, &old);
    }
    for value in [
        "translate(50%, 0)",
        "translate(1em, 0)",
        "rotate3d(1, 1, 1, 9deg)",
        "perspective(9px)",
    ] {
        let body = format!(r#"<rect {BOX} style="transform: {value}"/>"#);
        assert_eq!(
            drawn(&document(&body)).1,
            ["CSS units and functions in transform"],
            "{value}"
        );
    }
}

#[test]
fn an_svg_draws_a_plain_background_of_its_root() {
    let painted =
        |color: &str| document(&format!(r#"<rect width="40" height="40" fill="{color}"/>"#));
    let root = |style: &str| document("").replace("<svg ", &format!("<svg style='{style}' "));
    assert_drawn_as(&root("background:#0f0"), &painted("#0f0"));
    assert_drawn_as(
        &root("background:hsl(120deg 100% 50% / 50%)"),
        &painted("#00ff0080"),
    );
    assert_drawn_as(&root("background-color:hwb(120 0% 0%)"), &painted("#0f0"));
    let sheet = "<style>svg{background:red}</style>";
    assert_drawn_as(
        &document(sheet).replace("<svg ", "<svg style='background:blue' "),
        &painted("blue"),
    );
    let (pixels, found) = drawn(&document(sheet).replace("<svg ", "<svg style='background:none' "));
    assert!(pixels.iter().all(|&byte| byte == 0));
    assert_eq!(found, Vec::<String>::new());
    assert_eq!(
        drawn(&root("background:linear-gradient(red, blue)")).1,
        ["a background on the root"]
    );
}

#[test]
fn an_svg_reads_the_geometry_its_styles_set() {
    let old = document(&format!("<rect {BOX}/>"));
    let whole = "x:5px;y:5px;width:20px;height:10px";
    for new in [
        format!("<style>rect {{ {whole} }}</style><rect/>"),
        format!("<style>rect {{ {whole} }}</style><rect x='1' width='2'/>"),
        "<style>rect { x:9px;y:5px;height:10px }</style><rect width='20' style='x:5px'/>"
            .to_string(),
        "<style>rect{ x:5px!important }</style><rect y='5' width='20' height='10' style='x:9px'/>"
            .to_string(),
        format!("<rect style='{whole}'></rect>"),
        r#"<path style='d:path("M5 5H25V15H5Z")'/>"#.to_owned(),
        r#"<path d="M0 0H9V9Z" style="d:path(&quot;M5 5H25V15H5Z&quot;)"/>"#.to_owned(),
        "<style>rect{x:var(--x,5px);y:0.05208333in;width:50%;height:25%}</style><rect/>".to_owned(),
        format!("<s:rect xmlns:s='http://www.w3.org/2000/svg' style='{whole}'/>"),
    ] {
        assert_drawn_as(&document(&new), &old);
    }
    assert_drawn_as(
        &document(
            "<circle style='cx:20px;cy:20px;r:8px'/><ellipse style='cx:9px;cy:9px;rx:4px;ry:2px'/>",
        ),
        &document("<circle cx='20' cy='20' r='8'/><ellipse cx='9' cy='9' rx='4' ry='2'/>"),
    );
    for (left, body) in [
        ("calc(5px + 5px)", "<rect height='9' width='3'/>"),
        ("9", "<rect height='9' width='3'/>"),
    ] {
        let styled = body.replace("/>", &format!(" style='width:{left}'/>"));
        let (pixels, found) = drawn(&document(&styled));
        assert_eq!(found, ["geometry in CSS"], "{left}");
        assert_eq!(pixels, drawn(&document(body)).0);
    }
}

#[test]
fn an_svg_keeps_its_text_beside_what_is_rewritten() {
    let doctype = r#"<!DOCTYPE svg [<!ENTITY c "rgb(255 0 0 / 50%)"><!ENTITY r "<rect x='5' y='5' width='20' height='10' style='fill:rebeccapurple'/>">]>"#;
    let entities = format!(
        "{doctype}{}",
        document(&format!(
            r"<style>rect &gt; g, rect{{fill:&c;}}</style><rect {BOX}/>"
        ))
    );
    assert_drawn_as(
        &entities,
        &document(&format!(r#"<rect {BOX} fill="rgba(255,0,0,.5)"/>"#)),
    );
    let held = format!("{doctype}{}", document("&r;"));
    assert_eq!(
        drawn(&held).1,
        ["color names and notations past CSS Color 3"]
    );
    let quoted = r#"<text style='font-family:"A &amp; B", serif;fill:rgb(1 2 3 / 4%)'> </text>"#;
    assert_eq!(drawn(&document(quoted)).1, Vec::<String>::new());
}
