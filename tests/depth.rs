//! The recursive page tree walks of validation, optimization and the writer just under the
//! recursion ceiling (256) run on a 2 MiB thread without overflowing its stack, and a tree over
//! it fails with the recursion-depth error whatever `max_recursion_depth` says. A stack overflow aborts
//! the process, which fails the test. Debug builds have larger frames, so they get 16 MiB.

use pdf::{Config, Limits, Sentinel, WriteEnv, api};
use std::sync::atomic::AtomicBool;

/// A chain of `levels` `/Pages` nodes (objects 2..) with one page at the bottom.
fn chain_pdf(levels: usize) -> Vec<u8> {
    let mut objects = vec![b"<< /Type /Catalog /Pages 2 0 R >>".to_vec()];
    for i in 2..levels + 2 {
        let parent = if i == 2 {
            String::new()
        } else {
            format!("/Parent {} 0 R", i - 1)
        };
        objects.push(
            format!("<< /Type /Pages /Count 1 /Kids [{} 0 R] {parent} >>", i + 1).into_bytes(),
        );
    }
    objects.push(
        format!(
            "<< /Type /Page /Parent {} 0 R /MediaBox [0 0 10 10] >>",
            levels + 1
        )
        .into_bytes(),
    );

    pdf_of(&objects)
}

/// A classic PDF of `objects` (numbers 1..); object 1 is the catalog.
fn pdf_of(objects: &[Vec<u8>]) -> Vec<u8> {
    let mut f = b"%PDF-1.7\n".to_vec();
    let mut offsets = Vec::new();
    for (i, o) in objects.iter().enumerate() {
        offsets.push(f.len());
        f.extend_from_slice(format!("{} 0 obj\n", i + 1).as_bytes());
        f.extend_from_slice(o);
        f.extend_from_slice(b"\nendobj\n");
    }
    let xref = f.len();
    f.extend_from_slice(format!("xref\n0 {}\n0000000000 65535 f \n", objects.len() + 1).as_bytes());
    for o in offsets {
        f.extend_from_slice(format!("{o:010} 00000 n \n").as_bytes());
    }
    f.extend_from_slice(
        format!(
            "trailer\n<< /Size {} /Root 1 0 R >>\nstartxref\n{xref}\n%%EOF\n",
            objects.len() + 1
        )
        .as_bytes(),
    );
    f
}

/// Validates, optimizes and writes `data` on a thread with a small stack.
fn run(data: Vec<u8>) -> Result<(), pdf::Error> {
    let stack = if cfg!(debug_assertions) {
        16 << 20
    } else {
        2 << 20
    };
    let worker = std::thread::Builder::new()
        .stack_size(stack)
        .spawn(move || {
            let cfg = Config {
                limits: Limits {
                    max_recursion_depth: u64::MAX,
                    ..Limits::default()
                },
                ..Config::default()
            };
            let cancel = AtomicBool::new(false);
            let mut ctx = api::read_validate_and_optimize(&data, &cfg, &cancel)?;
            api::write_context(&mut ctx, &WriteEnv::parity(), &cancel).map(|_| ())
        });
    match worker.map(|w| w.join()) {
        Ok(Ok(r)) => r,
        _ => panic!("the walk thread did not finish"),
    }
}

#[test]
fn page_tree_walks_at_the_ceiling() {
    // Just under the ceiling: every walk reaches the page. The walks count their depth from
    // different starting points (as in Go), so the margin keeps every one of them under 256.
    if let Err(e) = run(chain_pdf(250)) {
        panic!("under the ceiling: {e}");
    }
    // Well over the ceiling, with max_recursion_depth = u64::MAX: an error, not an overflow.
    match run(chain_pdf(300)) {
        Err(e) => assert!(e.is(Sentinel::MaxRecursionDepth), "{e}"),
        Ok(()) => panic!("a page tree over the ceiling was accepted"),
    }
}

/// The marking of the objects of a duplicate font counts the direct nesting of each object, not
/// only the references: 200 objects of 200 nested dictionaries each are no 40,000 native levels.
#[test]
fn duplicate_font_graph_of_nested_direct_objects() {
    const CHAIN: usize = 200;
    const NESTING: usize = 200;
    let mut objects = vec![
        b"<< /Type /Catalog /Pages 2 0 R >>".to_vec(),
        b"<< /Type /Pages /Kids [3 0 R] /Count 1 >>".to_vec(),
        b"<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] \
           /Resources << /Font << /F1 4 0 R /F2 5 0 R >> >> >>"
            .to_vec(),
    ];
    let font = b"<< /Type /Font /Subtype /Type1 /BaseFont /Helvetica /X 6 0 R >>";
    objects.extend([font.to_vec(), font.to_vec()]);
    for i in 0..CHAIN {
        let leaf = if i + 1 < CHAIN {
            format!("{} 0 R", i + 7)
        } else {
            "0".to_string()
        };
        let (open, close) = ("<</a ".repeat(NESTING), ">>".repeat(NESTING));
        objects.push(format!("{open}{leaf}{close}").into_bytes());
    }
    if let Err(e) = run(pdf_of(&objects)) {
        assert!(e.is(Sentinel::MaxRecursionDepth), "{e}");
    }
}

/// Reads and validates `data` on a 2 MiB thread, the default of a spawned one.
fn validate(data: Vec<u8>, limits: Limits) -> Result<(), pdf::Error> {
    let worker = std::thread::Builder::new()
        .stack_size(2 << 20)
        .spawn(move || {
            let cfg = Config {
                limits,
                ..Config::default()
            };
            api::read_and_validate(&data, &cfg, &AtomicBool::new(false)).map(|_| ())
        });
    match worker.map(|w| w.join()) {
        Ok(Ok(r)) => r,
        _ => panic!("the validation thread did not finish"),
    }
}

/// The target annotation of a `GoTo3DView` action is the widget that holds the action.
#[test]
fn a_3d_view_action_on_its_own_annotation_is_an_error() {
    let objects = [
        "<< /Type /Catalog /Pages 2 0 R >>",
        "<< /Type /Pages /Count 1 /Kids [3 0 R] >>",
        "<< /Type /Page /Parent 2 0 R /MediaBox [0 0 10 10] /Annots [4 0 R] >>",
        "<< /Type /Annot /Subtype /Widget /Rect [0 0 1 1] \
         /A << /S /GoTo3DView /TA 4 0 R /V 0 >> >>",
    ]
    .map(|o| o.as_bytes().to_vec());
    assert!(validate(pdf_of(&objects), Limits::default()).is_err());
}

/// One acyclic path through eight graphs that validation walks with a depth count of their own, with
/// the given levels of each: page tree, annotation replies, actions, renditions, media clips, forms,
/// colour spaces and functions. Each object refers to the next one.
fn nested_graphs_pdf(levels: [usize; 8]) -> Vec<u8> {
    let [
        pages,
        replies,
        actions,
        renditions,
        clips,
        forms,
        spaces,
        functions,
    ] = levels;
    let stream = |d: &str| format!("<< {d} /Length 1 >>\nstream\n \nendstream");
    let form = |d: &str| {
        stream(&format!(
            "/Type /XObject /Subtype /Form /BBox [0 0 1 1] /Resources << {d} >>"
        ))
    };
    let mut o = vec!["<< /Type /Catalog /Pages 2 0 R >>".to_string()];
    for _ in 0..pages {
        let (parent, next) = (o.len(), o.len() + 2);
        let parent = if parent == 1 {
            String::new()
        } else {
            format!("/Parent {parent} 0 R")
        };
        o.push(format!(
            "<< /Type /Pages /Count 1 /Kids [{next} 0 R] {parent} >>"
        ));
    }
    let (parent, next) = (o.len(), o.len() + 2);
    o.push(format!(
        "<< /Type /Page /Parent {parent} 0 R /MediaBox [0 0 1 1] /Annots [{next} 0 R] >>"
    ));
    let mut push = |times: usize, f: &dyn Fn(&str) -> String| {
        for _ in 0..times {
            let next = format!("{} 0 R", o.len() + 2);
            o.push(f(&next));
        }
    };
    push(replies, &|r| {
        format!("<< /Subtype /Text /Rect [0 0 1 1] /IRT {r} >>")
    });
    push(1, &|r| {
        format!("<< /Subtype /Widget /Rect [0 0 1 1] /A {r} >>")
    });
    push(actions, &|r| {
        format!("<< /S /Named /N /NextPage /Next {r} >>")
    });
    push(1, &|r| format!("<< /S /Rendition /JS (x) /R {r} >>"));
    push(renditions, &|r| format!("<< /S /SR /R [{r}] >>"));
    push(1, &|r| format!("<< /S /MR /C {r} >>"));
    push(clips, &|r| format!("<< /S /MCS /D {r} >>"));
    push(1, &|r| format!("<< /S /MCD /D {r} >>"));
    push(forms, &|r| {
        form(&format!(
            "/ExtGState << /G << /SMask << /S /Alpha /G {r} >> >> >>"
        ))
    });
    push(1, &|r| {
        form(&format!("/ColorSpace << /C [/ICCBased {r}] >>"))
    });
    push(spaces, &|r| {
        stream(&format!("/N 1 /Alternate [/ICCBased {r}]"))
    });
    push(1, &|r| {
        stream(&format!("/N 1 /Alternate [/Separation /X /DeviceGray {r}]"))
    });
    push(functions, &|r| {
        format!("<< /FunctionType 3 /Domain [0 1] /Functions [{r}] /Bounds [] /Encode [0 1] >>")
    });
    push(1, &|_| {
        "<< /FunctionType 2 /Domain [0 1] /N 1 >>".to_string()
    });
    let objects: Vec<_> = o.into_iter().map(String::into_bytes).collect();
    pdf_of(&objects)
}

#[test]
fn graphs_nested_in_each_other_at_the_ceiling() {
    // At the default limit the whole path is validated.
    if let Err(e) = validate(nested_graphs_pdf([98; 8]), Limits::default()) {
        panic!("at the default limit: {e}");
    }
    // At the ceiling the path is refused before the stack overflows, also when it is made of the
    // graphs with the largest frames.
    let limits = Limits {
        max_recursion_depth: u64::MAX,
        ..Limits::default()
    };
    for levels in [[240; 8], [250, 0, 0, 0, 0, 250, 250, 250]] {
        match validate(nested_graphs_pdf(levels), limits) {
            Err(e) => assert!(e.is(Sentinel::MaxRecursionDepth), "{levels:?}: {e}"),
            Ok(()) => panic!("{levels:?} was accepted"),
        }
    }
}
