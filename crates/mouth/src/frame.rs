fn frame(sequence: u64, shape: Shape, sender: &str) -> UNMotionFrame {
    let mut f = UNMotionFrame::new(sequence);
    f.header.timestamp_basis = TimestampBasis::Unknown;
    f.header.stream_id = Some("un-denoise/mouth".into());
    f.metadata.producer = Some("U.N. DeNoise".into());
    f.sender_id = Some(sender.into());
    f.subject = Subject {
        kind: SubjectKind::Owner,
        id: None,
    };
    let m = shape.mouth;
    let open = m.vowels.iter().chain([&m.closed]).any(|&x| x > 0.);
    let mut mouth = MouthMotion {
        origin: MouthOrigin::Voice,
        state: match (shape.muted, open) {
            (true, _) => MouthState::Muted,
            (_, true) => MouthState::Active,
            _ => MouthState::Silent,
        },
        vowels: m.vowels,
        closed: m.closed,
        age_ns: Some(AGE.as_nanos() as u64),
    };
    mouth.tidy();
    f.mouth = Some(mouth);
    f
}

