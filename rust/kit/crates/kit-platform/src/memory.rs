//! Process memory counters.

/// `phys_footprint` of this process in bytes (what Activity Monitor's «Memory» shows; 0 when
/// `proc_pid_rusage` fails). Note: under macOS 26's xzone malloc, freed heap memory stays in the
/// footprint until the system is under memory pressure (`malloc_zone_pressure_relief` releases
/// nothing — measured), so this is the high-water mark of the heap, not its live size.
pub fn footprint() -> u64 {
    // rusage_info_v4 = uuid[16] + u64 fields; ri_phys_footprint is the 8th (index 7). The buffer
    // covers the whole struct.
    #[repr(C)]
    struct RusageV4 {
        uuid: [u8; 16],
        fields: [u64; 40],
    }
    unsafe extern "C" {
        fn proc_pid_rusage(pid: i32, flavor: i32, buffer: *mut RusageV4) -> i32;
    }
    const RUSAGE_INFO_V4: i32 = 4;
    const PHYS_FOOTPRINT: usize = 7;
    let mut r = RusageV4 { uuid: [0; 16], fields: [0; 40] };
    // SAFETY: the buffer is larger than rusage_info_v4 (16 + 37 × 8 bytes); our own pid.
    let rc = unsafe { proc_pid_rusage(std::process::id() as i32, RUSAGE_INFO_V4, &mut r) };
    if rc == 0 { r.fields[PHYS_FOOTPRINT] } else { 0 }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn footprint_follows_touched_heap() {
        let before = footprint();
        assert!(before > 0);
        let block = std::hint::black_box(vec![1u8; 64 << 20]);
        let held = footprint();
        assert!(held >= before + (60 << 20), "footprint {before} → {held} with 64 MB touched");
        drop(block);
    }
}
