use super::*;
use super::win_shm::{ShmReadSlot, ShmWriterPool};

#[test]
fn windows_shm_frame_roundtrip_resize_and_seqlock() {
    let mut pool = ShmWriterPool::new();
    let frame1: Vec<u8> = (0..4096).map(|i| (i % 251) as u8).collect();
    let (name1, cap1, seq1) = pool.write(1, &frame1).expect("write frame 1");
    let reader1 = ShmReadSlot::open(&name1, cap1).expect("open shm of tab 1");
    // A frame of another tab does not touch it.
    let (name2, ..) = pool.write(2, &frame1).expect("write frame of tab 2");
    assert_ne!(name1, name2);
    assert_eq!(reader1.read_frame(seq1, frame1.len()), Some(frame1.clone()));

    // The next frame of the same tab replaces the old one, which must not be read any more.
    let (same_name, _, seq2) = pool.write(1, &frame1).expect("write next frame");
    assert_eq!(same_name, name1);
    assert_eq!(reader1.read_frame(seq1, frame1.len()), None);
    assert!(reader1.read_frame(seq2, frame1.len()).is_some());

    // A larger frame gets a fresh mapping.
    let big_frame = vec![0xABu8; 512 * 1024];
    let (name_big, cap_big, seq_big) = pool.write(1, &big_frame).expect("write resized frame");
    assert_ne!(name_big, name1);
    let reader_big = ShmReadSlot::open(&name_big, cap_big).expect("open resized shm");
    assert_eq!(reader_big.read_frame(seq_big, big_frame.len()), Some(big_frame));

    assert!(pool.keep_only(&[1]));
    assert!(!pool.keep_only(&[1]));
    assert!(ShmReadSlot::open(&name2, cap1).is_none());
}

#[test]
fn private_tab_stays_empty_when_the_worker_cannot_start() {
    // An existing file that is not a program.
    unsafe { std::env::set_var("WOOBLE_PRIVATE_WORKER_EXE", concat!(env!("CARGO_MANIFEST_DIR"), "/Cargo.toml")) };
    let mut proxy = PrivateWorkerProxy::new(Arc::default());
    proxy.create_view(1, "https://example.com/", 100, 100, true, None, RendererMode::Software, &[]);
    unsafe { std::env::remove_var("WOOBLE_PRIVATE_WORKER_EXE") };

    // The proxy keeps owning the tab, so nothing hands it to the normal engine.
    assert!(proxy.has_tab(1));
    assert!(proxy.view_info(1).unwrap().loaded);
    assert!(matches!(proxy.drain_events()[..], [EngineEvent::Crashed { tab_id: 1, .. }]));
}
