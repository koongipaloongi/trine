//! `trine debug`: the debugger in a terminal (docs/DEBUGGING.md).
//!
//! Commands come from standard input and everything the debugger says goes to standard error, so
//! the program's own output stays apart from it. The program's input is `--input=FILE`.

use crate::debug::{place, short, Control, Front, Next, View, Why};
use std::io::{BufRead, IsTerminal, Write};

const HELP: &str = "\
break LINE [if COND]   pause there (FILE:LINE for an imported file); `break` alone lists them
delete N               remove breakpoint N
next                   run to the next line of this function
step                   the same, but go into the functions it calls
out                    run until this function returns
continue               run to the next breakpoint, or the end
vars                   this function's variables
print EXPR             a variable, field, index, sum or comparison, like `order.total > 10`
where                  the calls in progress
list                   the lines around this one
quit                   stop the program
The first letter is enough, and an empty line repeats the last next, step, out or continue.";

/// What `print` shows of a value, and `vars`
const LONG: usize = 2000;
const SHORT: usize = 180;

pub struct Terminal {
    echo: bool,
    last: Option<Next>,
}

impl Terminal {
    pub fn new() -> Terminal {
        eprintln!("the program is paused at its first line (`help` lists the commands)");
        Terminal { echo: !std::io::stdin().is_terminal(), last: None }
    }
}

/// The text of an absolute line
fn text(line: u32) -> Option<String> {
    let (src, n) = match crate::modules::locate(line) {
        Some((_, s, n)) => (s, n),
        None => (crate::stack::main_src(), line),
    };
    src.lines().nth((n as usize).checked_sub(1)?).map(str::to_string)
}

fn numbered(line: u32, at: u32) -> Option<String> {
    let t = text(line)?;
    let n = line % crate::modules::LINE_BASE;
    Some(format!("{} {:>4} | {}", if line == at { '>' } else { ' ' }, n, t).trim_end().to_string())
}

fn show_break(control: &Control, i: usize) -> String {
    let b = &control.breaks[i];
    let (file, line) = place(b.line, control.main());
    format!("breakpoint {} at {}:{}{}", b.id, file, line, b.condition().map(|c| format!(" if {}", c)).unwrap_or_default())
}

fn add_break(control: &mut Control, arg: &str) -> Result<String, String> {
    let (at, cond) = match arg.split_once(" if ") {
        Some((a, c)) => (a.trim(), Some(c.trim())),
        None => (arg, None),
    };
    let (file, line) = match at.rsplit_once(':') {
        Some((f, l)) => (Some(f), l),
        None => (None, at),
    };
    let asked: u32 = line.trim().parse().map_err(|_| "say which line, like `break 12`, `break util.tr:12` or `break 12 if n > 3`".to_string())?;
    let (_, _, line) = control.add(file, asked, cond)?;
    let shown = show_break(control, control.breaks.len() - 1);
    Ok(if line == asked { shown } else { format!("{} (line {} doesn't run anything)", shown, asked) })
}

impl Front for Terminal {
    fn paused(&mut self, why: &Why, view: &View, control: &mut Control) -> Next {
        std::io::stdout().flush().ok();
        let (function, at) = view.frame(0);
        let (file, line) = place(at.line, control.main());
        match why {
            Why::Failed(m) => eprintln!("the program failed: {}", m),
            Why::Condition(m) => eprintln!("breakpoint: {}", m),
            Why::Breakpoint => eprintln!("breakpoint"),
            _ => {}
        }
        eprintln!("{}:{} in {}", file, line, function);
        if let Some(l) = numbered(at.line, at.line) {
            eprintln!("{}", l);
        }
        loop {
            eprint!("(debug) ");
            std::io::stderr().flush().ok();
            let mut raw = Vec::new();
            if std::io::stdin().lock().read_until(b'\n', &mut raw).unwrap_or(0) == 0 {
                eprintln!();
                return Next::Stop;
            }
            let input = String::from_utf8_lossy(&raw).trim().to_string();
            if self.echo {
                eprintln!("{}", input);
            }
            let (word, arg) = input.split_once(char::is_whitespace).map_or((input.as_str(), ""), |(w, a)| (w, a.trim()));
            let is = |name: &str| word == name || (word.len() == 1 && name.starts_with(word));
            let go = if input.is_empty() {
                match self.last {
                    Some(n) => Some(n),
                    None => continue,
                }
            } else if is("next") {
                Some(Next::Over)
            } else if is("step") {
                Some(Next::Into)
            } else if is("out") {
                Some(Next::Out)
            } else if is("continue") {
                Some(Next::Continue)
            } else {
                None
            };
            if let Some(n) = go {
                self.last = Some(n);
                return n;
            }
            if is("quit") {
                return Next::Stop;
            } else if is("break") && arg.is_empty() {
                if control.breaks.is_empty() {
                    eprintln!("no breakpoints");
                }
                (0..control.breaks.len()).for_each(|i| eprintln!("{}", show_break(control, i)));
            } else if is("break") {
                eprintln!("{}", add_break(control, arg).unwrap_or_else(|e| e));
            } else if is("delete") {
                let n = arg.parse::<usize>().ok().and_then(|n| control.breaks.iter().position(|b| b.id == n));
                match n {
                    Some(i) => {
                        eprintln!("removed {}", show_break(control, i));
                        control.breaks.remove(i);
                    }
                    None => eprintln!("no breakpoint `{}` (`break` lists them)", arg),
                }
            } else if is("vars") {
                let vars = view.vars(0);
                if vars.is_empty() {
                    eprintln!("no variables yet");
                }
                vars.iter().for_each(|(n, v)| eprintln!("{} = {}", n, short(v, SHORT)));
            } else if is("print") {
                match view.eval(0, arg) {
                    _ if arg.is_empty() => eprintln!("print what? A variable, like `print total`"),
                    Ok(v) => eprintln!("{}", short(&v, LONG)),
                    Err(m) => eprintln!("{}", m),
                }
            } else if is("where") {
                for i in 0..view.depth() {
                    let (f, at) = view.frame(i);
                    let (file, line) = place(at.line, control.main());
                    eprintln!("{} {} at {}:{}", if i == 0 { '>' } else { ' ' }, f, file, line);
                }
            } else if is("list") {
                let first = at.line - (line - 1).min(5);
                (first..=at.line + 5).filter_map(|l| numbered(l, at.line)).for_each(|l| eprintln!("{}", l));
            } else if is("help") {
                eprintln!("{}", HELP);
            } else {
                eprintln!("unknown command `{}` (help lists them)", word);
            }
        }
    }
}
