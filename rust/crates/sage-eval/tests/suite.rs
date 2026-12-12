//! Fixture drift, scenario validity, and (runtime) the mandatory scenarios on the reference + scripted engines.

use sage_eval::oracle::Snapshot;
use sage_eval::scenario::{load_dir, scenarios_dir, VaultKind};
use sage_eval::{replica, shape, validate};

#[test]
fn committed_replica_matches_generator() {
    let s = shape::Shape::load(&replica::default_shape_path()).unwrap();
    let r = replica::build(&s);
    assert_eq!(r.notes.len(), 1494);
    assert_eq!(r.folders.len(), 162);
    let problems = replica::verify(&r, &replica::fixture_dir());
    assert!(problems.is_empty(), "{problems:#?}");
}

#[test]
fn replica_shape_equals_manifest_shape() {
    let s = shape::Shape::load(&replica::default_shape_path()).unwrap();
    let on_disk = shape::extract_raw_names(&replica::fixture_dir()).unwrap();
    assert_eq!(shape::Shape::stats_of(&on_disk), s.source);
}

#[test]
fn scenarios_validate_on_replica() {
    let all = load_dir(&scenarios_dir()).unwrap();
    let snap = Snapshot::take(&replica::fixture_dir()).unwrap();
    let issues = validate::validate(&all, VaultKind::Replica, &snap);
    assert!(issues.is_empty(), "{issues:#?}");
    let cov = validate::coverage(&all, VaultKind::Replica);
    assert!(cov.is_empty(), "{cov:#?}");
}

#[cfg(feature = "runtime")]
#[test]
fn mandatory_scenarios_pass_on_reference_and_scripted() {
    use sage_eval::runner::{run, RunOptions};
    use sage_eval::scenario::select;
    let all = load_dir(&scenarios_dir()).unwrap();
    let mandatory = select(&all, Some("mandatory"), VaultKind::Replica, None);
    let tmp = tempfile::tempdir().unwrap();
    let base = tmp.path().join("base");
    replica::materialize(&base).unwrap();
    for id in ["reference", "scripted"] {
        let spec = sage_eval::metrics::engine(id).unwrap();
        let mut driver = sage_eval::drivers::make(spec).unwrap();
        let opts = RunOptions {
            vault: VaultKind::Replica,
            base: base.clone(),
            out: tmp.path().join(id),
            filter: Some("mandatory".into()),
            full_suite: false,
            keep: false,
            seed: 7,
        };
        let rep = run(driver.as_mut(), &mandatory, &opts).unwrap();
        let failed: Vec<_> = rep.results.iter().filter(|r| !r.pass).map(|r| r.id.clone()).collect();
        assert!(failed.is_empty(), "{id}: {failed:?}");
        assert!(rep.guard.base_unchanged);
        assert!(rep.gate.pass, "{id}: {:?}", rep.gate.lines);
    }
}
