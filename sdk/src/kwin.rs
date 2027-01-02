//! Running a script in KWin.
//!
//! KWin numbers a script by how many are loaded. When an older script still has that number, or left it behind, the new one
//! never runs, and nothing says so. So look which numbers are in use first, and if KWin gives one of them, load once more.

/// A call to KWin: path, interface, method and text arguments. The answer is text too: a number, or what `Introspect` says.
pub type Call<'a> = &'a dyn Fn(&str, &str, &str, &[&str]) -> Result<String, String>;

/// A [`Call`] over a D-Bus connection that is already open.
#[cfg(feature = "zbus")]
pub fn ask(conn: &zbus::Connection, path: &str, interface: &str, method: &str, args: &[&str]) -> Result<String, String> {
    let to = Some("org.kde.KWin");
    let reply = match args {
        [] => zbus::block_on(conn.call_method(to, path, Some(interface), method, &())),
        [a] => zbus::block_on(conn.call_method(to, path, Some(interface), method, &(a,))),
        [a, b, ..] => zbus::block_on(conn.call_method(to, path, Some(interface), method, &(a, b))),
    };
    let body = reply.map_err(|e| e.to_string())?.body();
    Ok(body.deserialize::<i32>().map(|n| n.to_string()).or_else(|_| body.deserialize::<String>()).unwrap_or_default())
}

const SCRIPTING: &str = "org.kde.kwin.Scripting";
/// Each try takes one number, so this is how many may be stuck.
const TRIES: usize = 10;

/// Run the script in the file `path`. Returns the names to `unload` later: `name`, and those of copies that only hold a
/// stuck number.
pub fn run(call: Call, path: &str, name: &str) -> Result<Vec<String>, String> {
    let mut names = Vec::new();
    let result = load(call, path, name, &mut names);
    if result.is_err() {
        unload(call, &names);
    }
    result.map(|()| names)
}

fn load(call: Call, path: &str, name: &str, names: &mut Vec<String>) -> Result<(), String> {
    for n in 0..TRIES {
        let used = call("/Scripting", "org.freedesktop.DBus.Introspectable", "Introspect", &[]).unwrap_or_default();
        let name = if n == 0 { name.to_string() } else { format!("{name}-{n}") };
        let id = call("/Scripting", SCRIPTING, "loadScript", &[path, &name])?;
        let id: i32 = id.trim().parse().map_err(|_| format!("KWin answered {id:?}"))?;
        if id < 0 {
            return Err("KWin refused the script".into());
        }
        names.push(name);
        if !used.contains(&format!("\"Script{id}\"")) {
            return call(&format!("/Scripting/Script{id}"), "org.kde.kwin.Script", "run", &[]).map(drop);
        }
    }
    Err("KWin has no free number for the script".into())
}

pub fn unload<S: AsRef<str>>(call: Call, names: &[S]) {
    for name in names {
        let _ = call("/Scripting", SCRIPTING, "unloadScript", &[name.as_ref()]);
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::cell::RefCell;

    /// KWin as it was seen to behave (6.8.4).
    #[derive(Default)]
    struct Kwin {
        loaded: Vec<String>,
        /// The numbers in use, and by whom; `None` is stuck.
        numbers: Vec<(usize, Option<String>)>,
        ran: Vec<String>,
        refuses: bool,
        silent: bool,
    }
    fn answer(k: &RefCell<Kwin>, path: &str, method: &str, args: &[&str]) -> Result<String, String> {
        let k = &mut *k.borrow_mut();
        match method {
            "Introspect" if k.silent => Err("no".into()),
            "Introspect" => Ok(k.numbers.iter().map(|(n, _)| format!("<node name=\"Script{n}\"/>")).collect()),
            "loadScript" if k.refuses => Ok("-1".into()),
            "loadScript" => {
                k.loaded.push(args[1].into());
                let id = k.loaded.len();
                if !k.numbers.iter().any(|(n, _)| *n == id) {
                    k.numbers.push((id, Some(args[1].into())));
                }
                Ok(id.to_string())
            }
            "unloadScript" => {
                k.loaded.retain(|n| n != args[0]);
                k.numbers.retain(|(_, n)| n.as_deref() != Some(args[0]));
                Ok(String::new())
            }
            "run" => {
                let owner = k.numbers.iter().find(|(n, _)| path == format!("/Scripting/Script{n}")).ok_or("no such path")?;
                k.ran.extend(owner.1.clone());
                Ok(String::new())
            }
            _ => unreachable!(),
        }
    }
    fn start(k: &RefCell<Kwin>, name: &str) -> Result<Vec<String>, String> {
        run(&|p, _, m, a| answer(k, p, m, a), "/file.js", name)
    }

    #[test]
    fn runs_a_script_and_unloads_it() {
        let k = RefCell::new(Kwin::default());
        let names = start(&k, "a").unwrap();
        assert_eq!((&names, &k.borrow().ran), (&vec!["a".to_string()], &vec!["a".to_string()]));
        unload(&|p, _, m, a| answer(&k, p, m, a), &names);
        assert!(k.borrow().loaded.is_empty() && k.borrow().numbers.is_empty());
    }
    #[test]
    fn passes_numbers_that_are_taken() {
        // Nothing is loaded, but the first two numbers are stuck.
        let k = RefCell::new(Kwin { numbers: vec![(1, None), (2, None)], ..Default::default() });
        assert_eq!(start(&k, "a").unwrap(), ["a", "a-1", "a-2"]);
        assert_eq!(k.borrow().ran, ["a-2"]);
        // Another script with number 2 is still there after the first one went.
        let k = RefCell::new(Kwin { loaded: vec!["b".into()], numbers: vec![(2, Some("b".into()))], ..Default::default() });
        assert_eq!(start(&k, "a").unwrap(), ["a", "a-1"]);
        assert_eq!(k.borrow().ran, ["a-1"]);
    }
    #[test]
    fn gives_up_and_leaves_nothing_behind() {
        let k = RefCell::new(Kwin { numbers: (1..=TRIES).map(|n| (n, None)).collect(), ..Default::default() });
        assert!(start(&k, "a").is_err() && k.borrow().loaded.is_empty() && k.borrow().ran.is_empty());
        let k = RefCell::new(Kwin { refuses: true, ..Default::default() });
        assert!(start(&k, "a").is_err());
        // Without the list it runs as before.
        let k = RefCell::new(Kwin { silent: true, ..Default::default() });
        assert!(start(&k, "a").is_ok() && k.borrow().ran == ["a"]);
    }
}
