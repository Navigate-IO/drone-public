//! The exchange a ground node drives: `hi` -> `rval` -> `bye`.
use crate::{
    model::{ClientData, Reply},
    store::Store,
};

pub fn handle(store: &mut Store, client: &ClientData, our_ip: &str) -> Result<Reply, &'static str> {
    let core = &client.core;
    let srep = match core.ccmd.trim().to_ascii_lowercase().as_str() {
        "hi" => "sval",
        "rlog" => "buby",
        "rval" => {
            let data = client.data.as_ref().ok_or("rval without data")?;
            store.add(client);
            if data.dlen == data.dump.len() as i64 { "buby" } else { "ping" }
        }
        _ => return Ok(Reply { srep: Some("done"), ..Default::default() }),
    };
    Ok(Reply {
        srep: Some(srep),
        sip: Some(our_ip.to_string()),
        sts: core.fts,
        stsb: store.resume_from(core.fox, core.ftso, core.ftsr),
        stse: core.ftsr,
    })
}

#[cfg(test)]
mod tests {
    use super::*;
    use serde_json::{json, Value};

    fn run(store: &mut Store, v: Value) -> Reply {
        handle(store, &serde_json::from_value(v).unwrap(), "10.0.0.1").unwrap()
    }
    fn store() -> Store { Store::new("T", 7) }
    fn core(ccmd: &str) -> Value {
        json!({"core": {"ccmd": ccmd, "fox": 4, "fip": "192.168.40.84", "fts": 1061, "fbv": -1, "ftso": 1000, "ftsr": 1060, "elev": 121.3}})
    }
    fn rval(dlen: i64) -> Value {
        let mut v = core("rval");
        v["data"] = json!({"fox": 4, "dlen": dlen, "ftso": 1000, "dump": [{"rts": 1000, "t": 1.0}, {"rts": 1060, "t": null, "lat": 38.9}]});
        v
    }
    fn reply(srep: &'static str, sts: i64, stsb: i64, stse: i64) -> Reply {
        Reply { srep: Some(srep), sip: Some("10.0.0.1".into()), sts, stsb, stse }
    }

    #[test]
    fn hi_asks_for_the_whole_range_with_a_decimal_elevation() {
        assert_eq!(run(&mut store(), core("hi")), reply("sval", 1061, 1000, 1060));
    }

    #[test]
    fn commands_ignore_case_and_spaces() {
        assert_eq!(run(&mut store(), core(" HI ")).srep, Some("sval"));
    }

    #[test]
    fn rval_stores_and_says_goodbye() {
        let mut s = store();
        assert_eq!(run(&mut s, rval(2)), reply("buby", 1061, 1061, 1060));
        assert_eq!(s.dump(1)["collectData"][0]["data"][1], json!({"ts": 1060, "t": null, "lat": 38.9}));
    }

    #[test]
    fn rval_with_a_wrong_count_asks_again() {
        assert_eq!(run(&mut store(), rval(3)).srep, Some("ping"));
    }

    #[test]
    fn rlog_is_acknowledged() {
        assert_eq!(run(&mut store(), core("rlog")).srep, Some("buby"));
    }

    #[test]
    fn bye_and_unknown_commands_are_done() {
        let done = Reply { srep: Some("done"), ..Default::default() };
        assert_eq!(run(&mut store(), core("bye")), done);
        assert_eq!(run(&mut store(), core("zzz")), done);
    }

    #[test]
    fn rval_without_data_is_an_error() {
        assert!(handle(&mut store(), &serde_json::from_value(core("rval")).unwrap(), "x").is_err());
    }
}
