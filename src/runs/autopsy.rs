//! Decode the monitor's resource mask and bounded, Run-local descriptor graph.
use crate::helper::{Reader, codec::protocol};
use crate::remote::Error;
use serde_json::{Value, json};

pub(super) fn resources(r: &mut Reader<'_>) -> Result<Option<Value>, Error> {
    let mask = r.int()?;
    if mask == 0 {
        return Ok(None);
    } // Pre-metrics durable Run
    if mask > 4095 || mask & 7 != 7 {
        return Err(protocol("invalid resource mask"));
    }
    let mut values = [None; 12];
    for (bit, slot) in values.iter_mut().enumerate() {
        if mask & (1 << bit) != 0 {
            *slot = Some(r.long()?);
        }
    }
    let [
        user,
        system,
        rss,
        peak,
        oom_kill,
        high,
        usage,
        cpu_user,
        cpu_system,
        oom,
        nr_throttled,
        throttled_usec,
    ] = values;
    let oom_killed = oom_kill.is_some_and(|n| n > 0);
    Ok(Some(json!({
        "rusage":{"user_usec":user,"system_usec":system,"max_rss_kib":rss},
        "memory_peak_bytes":peak,
        "memory_events":{"oom":oom,"oom_kill":oom_kill,"high":high},
        "cpu_stat":{
            "usage_usec":usage,
            "user_usec":cpu_user,
            "system_usec":cpu_system,
            "nr_throttled":nr_throttled,
            "throttled_usec":throttled_usec
        },
        "oom_killed":oom_killed
    })))
}

pub(super) fn snapshot(r: &mut Reader<'_>, run: Value) -> Result<Value, Error> {
    if !r.boolean()? {
        if run["status"] != "exited" {
            return Err(protocol("missing live evidence"));
        }
        return Ok(json!({"run":run,"live":null}));
    }
    let leader = r.int()?;
    let partial = r.boolean()?;
    let count = r.int()?;
    if leader == 0 || run["status"] != "running" || !(1..=128).contains(&count) {
        return Err(protocol("invalid live process count"));
    }
    let mut processes = Vec::new();
    let mut pids = std::collections::BTreeSet::new();
    for _ in 0..count {
        let pid = r.int()?;
        let parent = r.int()?;
        let pgid = r.int()?;
        let name = r.text()?;
        let state = char::from(r.byte()?);
        let wait = r.text()?;
        let rss = r.long()?;
        if pid == 0
            || !pids.insert(pid)
            || !state.is_ascii_alphabetic()
            || name.len() > 63
            || wait.len() > 127
            || (run["containment"] == "pgid" && pgid != leader)
        {
            return Err(protocol("invalid live process"));
        }
        processes.push(
            json!({"pid":pid,"ppid":parent,"pgid":pgid,"comm":name,"state":state,
            "wchan":(!wait.is_empty()).then_some(wait),"rss_kib":(rss!=u64::MAX).then_some(rss)}),
        );
    }
    let count = r.int()?;
    if count > 512 {
        return Err(protocol("excessive descriptor count"));
    }
    let mut links = Vec::new();
    let mut peers = Vec::new();
    for i in 0..count {
        let pid = r.int()?;
        let fd = r.int()?;
        let socket = r.boolean()?;
        let mode = match r.byte()? {
            0 => "read",
            1 => "write",
            2 => "both",
            3 => "unknown",
            _ => return Err(protocol("invalid descriptor mode")),
        };
        let inode = r.long()?;
        let local = r.text()?;
        let remote = r.text()?;
        let state = r.text()?;
        let n = r.int()?;
        if !pids.contains(&pid)
            || n >= count
            || local.len() > 47
            || remote.len() > 47
            || state.len() > 3
        {
            return Err(protocol("invalid descriptor evidence"));
        }
        let mut indices = Vec::new();
        for _ in 0..n {
            let index = r.int()?;
            if index >= count || index == i {
                return Err(protocol("invalid peer index"));
            }
            indices.push(index as usize);
        }
        peers.push(indices);
        links.push(json!({"pid":pid,"fd":fd,"kind":if socket{"socket"}else{"pipe"},
          "mode":mode,"inode":inode,"tcp":(!state.is_empty()).then(||json!({"local":local,"remote":remote,"state":state}))}));
    }
    for (i, indices) in peers.into_iter().enumerate() {
        let mut ids = std::collections::BTreeSet::new();
        for index in indices {
            ids.insert(
                links[index]["pid"]
                    .as_u64()
                    .ok_or_else(|| protocol("missing peer pid"))?,
            );
        }
        links[i]["peer_pids"] = json!(ids);
    }
    Ok(
        json!({"run":run,"live":{"leader_pid":leader,"partial":partial,"processes":processes,"links":links}}),
    )
}
