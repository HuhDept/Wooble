use super::win_shm::{ShmReadSlot, ShmWriterPool};

#[test]
fn windows_shm_frame_roundtrip_resize_and_seqlock() {
    let mut pool = ShmWriterPool::new();
    let frame1: Vec<u8> = (0..4096).map(|i| (i % 251) as u8).collect();
    let (slot1, name1, cap1, seq1) = pool.write(&frame1).expect("write frame 1");
    let reader1 = ShmReadSlot::open(&name1, cap1).expect("open shm slot 1");
    assert_eq!(reader1.read_frame(seq1, frame1.len()), Some(frame1.clone()));
    // Wrong expected sequence must be rejected cleanly by seqlock guard.
    assert_eq!(reader1.read_frame(seq1 + 99, frame1.len()), None);

    // Write 3 larger frames so slot 0 wraps around and grows with a fresh epoch name.
    let big_frame = vec![0xABu8; 512 * 1024];
    let mut last = None;
    for _ in 0..3 {
        last = pool.write(&big_frame);
    }
    let (slot_big, name_big, cap_big, seq_big) = last.expect("write resized frame");
    assert_eq!(slot_big, slot1);
    assert_ne!(name_big, name1, "resized slot must rotate section name");
    let reader_big = ShmReadSlot::open(&name_big, cap_big).expect("open resized shm");
    let decoded = reader_big.read_frame(seq_big, big_frame.len()).expect("read resized");
    assert_eq!(decoded.len(), big_frame.len());
    assert!(decoded.iter().all(|&b| b == 0xAB));

    pool.clear();
    assert!(pool.is_empty());
}
