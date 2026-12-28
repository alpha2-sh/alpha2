use std::time::Duration;

const MARK: &[u8] = b"A2FAULT ";
const SEARCHED_BYTES: usize = 512;

pub(crate) fn run(bytes: &[u8], step: &str) {
    let start = &bytes[..bytes.len().min(SEARCHED_BYTES)];
    let Some(text) = start
        .windows(MARK.len())
        .position(|window| window == MARK)
        .and_then(|at| std::str::from_utf8(&start[at + MARK.len()..]).ok())
    else {
        return;
    };
    let mut words = text.split_whitespace();
    if words.next() != Some(step) {
        return;
    }
    let fault = words.next().unwrap_or_default();
    let number = words.next().and_then(|word| word.parse::<u32>().ok());
    match fault {
        "overflow" => {
            std::hint::black_box(overflow(1));
        }
        "abort" => std::process::abort(),
        "exit" => std::process::exit(
            number
                .and_then(|code| i32::try_from(code).ok())
                .unwrap_or(7),
        ),
        "allocate" => {
            let mut held = Vec::new();
            loop {
                held.push(std::hint::black_box(vec![1_u8; 1 << 20]));
            }
        }
        "loop" => loop {
            std::hint::spin_loop();
        },
        "sleep" => std::thread::sleep(Duration::from_millis(number.unwrap_or(1000).into())),
        "leak" => std::mem::forget(std::hint::black_box(vec![
            1_u8;
            number
                .and_then(|mebibytes| usize::try_from(mebibytes).ok())
                .unwrap_or(1)
                << 20
        ])),
        other => panic!("no such fault: {other}"),
    }
}

#[expect(unconditional_recursion, reason = "the fault")]
fn overflow(depth: u64) -> u64 {
    let frame = std::hint::black_box([depth; 64]);
    overflow(depth + 1) + frame[7]
}
