//! Output files: partial files, replacing writes, and file size limits.

use super::*;

#[test]
fn an_audio_encode_thread_that_cannot_start_fails_the_open_and_leaves_no_partial() {
    // At a thread limit the open fails without panicking, and no
    // header-only partial blocks a retry.
    let path = output_path("audio-thread-refused");
    let _ = fs::remove_file(&path);
    crate::encode::REFUSE_AUDIO_ENCODE_THREAD.set(true);
    let error = NativeAvEncodeSink::create(&path, &av_config(48_000))
        .err()
        .expect("the open fails");
    assert!(
        matches!(&error, EncodeError::Adapter(message) if message.contains("failed to start the audio encode thread")),
        "{error:?}"
    );
    assert!(!partial_beside(&path).exists());
    assert!(!path.exists());
    let sink = NativeAvEncodeSink::create(&path, &av_config(48_000)).expect("the retry opens");
    drop(sink);
    assert!(!partial_beside(&path).exists());

    let muxed = output_path("audio-thread-refused-mux").with_extension("mp4");
    let _ = fs::remove_file(&muxed);
    let video = mp4_video_encoder();
    let audio = crate::AudioStreamConfig {
        codec: crate::NativeAudioCodec::Aac,
        sample_rate: 48_000,
        speakers: alpha2_media::SpeakerLayout::STEREO,
        bit_rate: 128_000,
    };
    crate::encode::REFUSE_AUDIO_ENCODE_THREAD.set(true);
    let error = crate::mux::Muxer::open(
        &muxed,
        alpha2_media::Container::Mp4,
        &video,
        ra(1, 30),
        Some(audio),
    )
    .err()
    .expect("the muxer's open fails");
    assert!(
        matches!(&error, EncodeError::Adapter(message) if message.contains("failed to start the audio encode thread")),
        "{error:?}"
    );
    assert!(!partial_beside(&muxed).exists());
    drop(
        crate::mux::Muxer::open(
            &muxed,
            alpha2_media::Container::Mp4,
            &video,
            ra(1, 30),
            Some(audio),
        )
        .expect("the retry opens"),
    );
    assert!(!partial_beside(&muxed).exists());
}

#[test]
fn an_output_that_fails_to_open_removes_the_partial_it_created() {
    // The partial exists before the encoders open; a failure in between must remove it.
    let path = output_path("av-encoder-refused");
    let _ = fs::remove_file(&path);
    let error = NativeAvEncodeSink::create_with_video_encoder(
        &path,
        &av_config(48_000),
        "alpha2_no_such_encoder",
    )
    .err()
    .expect("no such encoder");
    assert!(matches!(error, EncodeError::Adapter(_)), "{error:?}");
    assert!(!partial_beside(&path).exists());

    let video = output_path("encoder-refused");
    let _ = fs::remove_file(&video);
    let error = NativeVideoEncodeSink::create_selected(
        &video,
        &av_config(48_000).video,
        Some("alpha2_no_such_encoder"),
        &|_| 1,
    )
    .err()
    .expect("no such encoder");
    assert!(matches!(error, EncodeError::Adapter(_)), "{error:?}");
    assert!(!partial_beside(&video).exists());

    // The muxer claims its partial before it checks the streams against the container.
    let muxed = output_path("not-offered").with_extension("mov");
    let _ = fs::remove_file(&muxed);
    let encoder = mp4_video_encoder();
    let error = crate::mux::Muxer::open(
        &muxed,
        alpha2_media::Container::Mov,
        &encoder,
        ra(1, 30),
        Some(crate::AudioStreamConfig {
            codec: crate::NativeAudioCodec::Opus,
            sample_rate: 48_000,
            speakers: alpha2_media::SpeakerLayout::STEREO,
            bit_rate: 96_000,
        }),
    )
    .err()
    .expect("MOV offers no Opus");
    assert!(
        matches!(&error, EncodeError::Adapter(message) if message.contains("mov does not offer audio codec opus")),
        "{error:?}"
    );
    assert!(!partial_beside(&muxed).exists());
}

/// Each transactional output opened at `path`, holding its partial until dropped.
fn open_each_output(
    target: impl Into<crate::OutputTarget>,
    kind: &str,
) -> Result<Box<dyn std::any::Any>, EncodeError> {
    let target = target.into();
    Ok(match kind {
        "av" => Box::new(NativeAvEncodeSink::create(&target, &av_config(48_000))?),
        "video" => Box::new(NativeVideoEncodeSink::create(
            &target,
            &av_config(48_000).video,
        )?),
        "wav" => Box::new(NativeWavEncodeSink::create(&target, 48_000, 2)?),
        "mux" => Box::new(crate::mux::Muxer::open(
            &target,
            alpha2_media::Container::Mp4,
            &mp4_video_encoder(),
            ra(1, 30),
            None,
        )?),
        other => unreachable!("{other}"),
    })
}

const OUTPUT_KINDS: [(&str, &str); 4] = [
    ("av", "mp4"),
    ("video", "mp4"),
    ("wav", "wav"),
    ("mux", "mp4"),
];

#[test]
fn a_partial_file_no_running_export_holds_is_taken_over() {
    // A killed host removes nothing, so a later output takes over the stale partial.
    for (kind, extension) in OUTPUT_KINDS {
        let path = output_path(&format!("stale-partial-{kind}")).with_extension(extension);
        let _ = fs::remove_file(&path);
        let partial = partial_beside(&path);
        fs::write(&partial, b"what a killed export left").expect("stale partial");
        let output = open_each_output(&path, kind)
            .unwrap_or_else(|error| panic!("{kind}: a stale partial refused the output: {error}"));
        assert!(
            !fs::read(&partial)
                .expect("the output's partial")
                .starts_with(b"what a killed"),
            "{kind}: the stale bytes were not discarded"
        );
        drop(output);
        assert!(!partial.exists(), "{kind}: the partial outlived its output");
        assert!(!path.exists(), "{kind}");
    }
    let path = output_path("stale-partial-finished").with_extension("wav");
    let _ = fs::remove_file(&path);
    fs::write(partial_beside(&path), [0xAB_u8; 4096]).expect("stale partial");
    let cancel = CancelToken::default();
    let mut sink = NativeWavEncodeSink::create(&path, 48_000, 1).expect("the sink opens");
    sink.write_audio(
        &AudioBlock {
            start_sample: 0,
            sample_rate: 48_000,
            speakers: alpha2_media::SpeakerLayout::MONO,
            channels: vec![vec![0.5_f32; 4]],
        },
        &cancel,
    )
    .expect("block");
    sink.finish_audio(&cancel).expect("finish");
    let mut expected = float_wav_header(48_000, 1, 16).expect("header");
    for _ in 0..4 {
        expected.extend_from_slice(&0.5_f32.to_le_bytes());
    }
    assert_eq!(fs::read(&path).expect("wav"), expected);
    assert!(!partial_beside(&path).exists());
    fs::remove_file(path).expect("cleanup");
}

#[test]
fn an_existing_output_is_refused_unless_the_output_replaces_it() {
    for (kind, extension) in OUTPUT_KINDS {
        let path = output_path(&format!("existing-{kind}")).with_extension(extension);
        fs::write(&path, b"old").expect("old file");
        let error = open_each_output(&path, kind)
            .err()
            .unwrap_or_else(|| panic!("{kind}: an existing output was opened"));
        assert!(
            error.to_string().contains("refusing to overwrite"),
            "{kind}: {error}"
        );
        assert!(!partial_beside(&path).exists(), "{kind}");
        // When replacing, the old file stays whole until the rename; an
        // unfinished output leaves it.
        let output = open_each_output(crate::OutputTarget::replacing(&path), kind)
            .unwrap_or_else(|error| panic!("{kind}: replacing refused: {error}"));
        assert_eq!(fs::read(&path).expect("old file"), b"old", "{kind}");
        drop(output);
        assert_eq!(fs::read(&path).expect("old file"), b"old", "{kind}");
        assert!(!partial_beside(&path).exists(), "{kind}");
        fs::remove_file(&path).expect("cleanup");
    }
}

#[test]
fn a_replacing_output_renames_over_the_old_file() {
    let path = output_path("replacing-finished").with_extension("wav");
    fs::write(&path, b"old").expect("old file");
    // A second name for the old file, to check afterwards that the new one is a different file.
    let old = path.with_extension("old.wav");
    let _ = fs::remove_file(&old);
    fs::hard_link(&path, &old).expect("a second name for the old file");
    let cancel = CancelToken::default();
    let mut sink = NativeWavEncodeSink::create(crate::OutputTarget::replacing(&path), 48_000, 1)
        .expect("the sink opens");
    sink.write_audio(
        &AudioBlock {
            start_sample: 0,
            sample_rate: 48_000,
            speakers: alpha2_media::SpeakerLayout::MONO,
            channels: vec![vec![0.5_f32; 4]],
        },
        &cancel,
    )
    .expect("block");
    assert_eq!(fs::read(&path).expect("old file"), b"old");
    sink.finish_audio(&cancel).expect("finish");
    let written = fs::read(&path).expect("new file");
    assert!(
        written.starts_with(b"RIFF"),
        "the old bytes are still there"
    );
    // A rename, not a truncation: whoever has the old file open keeps its bytes.
    assert!(!alpha2_os::same_file_at(&path, &old).expect("file identities"));
    assert_eq!(fs::read(&old).expect("the old file"), b"old");
    assert!(!partial_beside(&path).exists());
    fs::remove_file(path).expect("cleanup");
    fs::remove_file(old).expect("cleanup");
}

#[test]
fn a_replacing_output_refuses_a_directory_or_a_symbolic_link_before_writing() {
    let directory = output_path("replacing-directory-output");
    let _ = fs::remove_dir(&directory);
    fs::create_dir(&directory).expect("directory");
    for (kind, _) in OUTPUT_KINDS {
        let error = open_each_output(crate::OutputTarget::replacing(&directory), kind)
            .err()
            .unwrap_or_else(|| panic!("{kind}: a directory was opened as an output"));
        assert!(
            error.to_string().contains("not a regular file"),
            "{kind}: {error}"
        );
        assert!(!partial_beside(&directory).exists(), "{kind}");
    }
    fs::remove_dir(&directory).expect("cleanup");
    #[cfg(unix)]
    {
        let target = output_path("replacing-link-target").with_extension("wav");
        let link = output_path("replacing-link").with_extension("wav");
        fs::write(&target, b"linked").expect("target");
        let _ = fs::remove_file(&link);
        std::os::unix::fs::symlink(&target, &link).expect("link");
        let error = open_each_output(crate::OutputTarget::replacing(&link), "wav")
            .expect_err("a symbolic link was opened as an output");
        assert!(error.to_string().contains("not a regular file"), "{error}");
        assert!(!partial_beside(&link).exists());
        assert_eq!(fs::read(&target).expect("target"), b"linked");
        fs::remove_file(&link).expect("cleanup");
        fs::remove_file(&target).expect("cleanup");
    }
    // Windows file symlinks need a privilege; a junction does not and is refused the same way.
    #[cfg(windows)]
    {
        let target = output_path("replacing-junction-target");
        let link = output_path("replacing-junction").with_extension("wav");
        let _ = fs::remove_dir(&link);
        fs::create_dir_all(&target).expect("target");
        let made = std::process::Command::new("cmd")
            .args(["/C", "mklink", "/J"])
            .arg(&link)
            .arg(&target)
            .output()
            .expect("mklink");
        assert!(made.status.success(), "{made:?}");
        let error = open_each_output(crate::OutputTarget::replacing(&link), "wav")
            .expect_err("a junction was opened as an output");
        assert!(error.to_string().contains("not a regular file"), "{error}");
        assert!(!partial_beside(&link).exists());
        assert_eq!(fs::read_dir(&target).expect("target").count(), 0);
        fs::remove_dir(&link).expect("cleanup");
        fs::remove_dir(&target).expect("cleanup");
    }
}

#[test]
fn a_partial_file_a_running_export_holds_is_refused_by_name() {
    for (kind, extension) in OUTPUT_KINDS {
        let path = output_path(&format!("held-partial-{kind}")).with_extension(extension);
        let _ = fs::remove_file(&path);
        let partial = partial_beside(&path);
        let running = open_each_output(&path, kind).expect("the first output opens");
        let error = open_each_output(&path, kind)
            .err()
            .unwrap_or_else(|| panic!("{kind}: two outputs wrote one partial file"));
        let message = error.to_string();
        assert!(
            message.contains("another export is writing this output")
                && message.contains(&partial.display().to_string()),
            "{kind}: {message}"
        );
        assert!(
            partial.exists(),
            "{kind}: the refusal removed the running output's partial"
        );
        drop(running);
        assert!(!partial.exists(), "{kind}");
        drop(
            open_each_output(&path, kind).expect("the path is free once the first output is gone"),
        );
    }
}

#[test]
fn a_replacing_write_keeps_the_old_file_until_it_finishes() {
    let path = output_path("replacing-write").with_extension("png");
    let partial = partial_beside(&path);
    fs::write(&path, b"old").expect("old file");
    let error = crate::write_whole(crate::OutputTarget::replacing(&path), |file| {
        std::io::Write::write_all(file, b"half").map_err(|error| error.to_string())?;
        Err("the disk is full".into())
    })
    .expect_err("a failed write fails");
    assert!(error.to_string().contains("the disk is full"), "{error}");
    assert_eq!(fs::read(&path).expect("old file"), b"old");
    assert!(!partial.exists());

    let held_final = output_path("replacing-held").with_extension("png");
    let _ = fs::remove_file(&held_final);
    let held = crate::partial::PartialOutput::claim(
        &(&held_final).into(),
        crate::partial::SeekNeed::NotNeeded,
    )
    .expect("a running output");
    let error = crate::write_whole(crate::OutputTarget::replacing(&held_final), |_| Ok(()))
        .expect_err("a held partial");
    assert!(
        error.to_string().contains(crate::PARTIAL_OUTPUT_IN_USE),
        "{error}"
    );
    drop(held);

    crate::write_whole(crate::OutputTarget::replacing(&path), |file| {
        std::io::Write::write_all(file, b"new").map_err(|error| error.to_string())
    })
    .expect("a regular file is replaced");
    assert_eq!(fs::read(&path).expect("new file"), b"new");
    assert!(!partial.exists());
    fs::remove_file(&path).expect("cleanup");

    let directory = output_path("replacing-directory").with_extension("png");
    fs::create_dir(&directory).expect("directory");
    let error = crate::write_whole(crate::OutputTarget::replacing(&directory), |_| Ok(()))
        .expect_err("a directory");
    assert!(error.to_string().contains("not a regular file"), "{error}");
    assert!(directory.is_dir() && !partial_beside(&directory).exists());
    fs::remove_dir(directory).expect("cleanup");
}

#[test]
fn removing_a_stale_partial_leaves_a_running_exports_partial() {
    let _child = child_process_lock();
    let path = output_path("remove-stale-partial");
    let _ = fs::remove_file(&path);
    let partial = partial_beside(&path);
    assert!(!crate::remove_stale_partial_output(&path).expect("nothing to remove"));
    let running = NativeAvEncodeSink::create(&path, &av_config(48_000)).expect("sink");
    let refused = crate::remove_stale_partial_output(&path);
    assert!(
        matches!(&refused, Err(EncodeError::OutputInUse(message)) if message.starts_with(crate::PARTIAL_OUTPUT_IN_USE)),
        "{refused:?}"
    );
    assert!(partial.exists(), "a running export's partial was removed");
    drop(running);
    fs::write(&partial, b"stale").expect("stale partial");
    assert!(crate::remove_stale_partial_output(&path).expect("stale partial"));
    assert!(!partial.exists());
}

/// HLS playlists and `ffconcat` lists, which open other files, never open, whatever the file name.
#[test]
fn a_source_that_names_other_files_is_refused() {
    let named = corpus("h264-bt709-copy.mp4");
    let directory = output_path("names-other-files").with_extension("");
    fs::create_dir_all(&directory).expect("scratch directory");
    fs::copy(&named, directory.join("sibling.mp4")).expect("sibling");
    let playlist = directory.join("upload.m3u8");
    fs::write(
        &playlist,
        format!(
            "#EXTM3U\n#EXT-X-TARGETDURATION:2\n#EXTINF:2.0,\n{}\n#EXT-X-ENDLIST\n",
            named.canonicalize().expect("absolute").display()
        ),
    )
    .expect("playlist");
    let list = directory.join("upload.mp4");
    fs::write(&list, "ffconcat version 1.0\nfile sibling.mp4\n").expect("list");
    for (path, demuxer) in [(&playlist, "hls"), (&list, "concat")] {
        let probed = probe(path);
        assert!(
            matches!(&probed, Err(DecodeError::Unsupported(message)) if message.contains(demuxer)),
            "{demuxer}: {probed:?}"
        );
        assert!(NativeDecoder::open(path).is_err(), "{demuxer}");
        assert!(NativeAudioDecoder::open(path, 48_000).is_err(), "{demuxer}");
    }
    fs::remove_dir_all(directory).expect("cleanup");
}

/// RGBA noise, which an encoder cannot compress much.
#[cfg(unix)]
fn noise_frame(pts: MediaTime, seed: u32, width: u32, height: u32) -> DecodedVideoFrame {
    let mut frame = rgba_frame_sized(pts, [0, 0, 0, 255], width, height);
    let mut state = seed.wrapping_mul(2_654_435_761).max(1);
    let bytes = (0..width * height * 4)
        .map(|index| {
            state ^= state << 13;
            state ^= state >> 17;
            state ^= state << 5;
            if index % 4 == 3 {
                255
            } else {
                state.to_le_bytes()[0]
            }
        })
        .collect::<Vec<u8>>();
    frame.planes[0].bytes = bytes.into();
    frame
}

#[cfg(unix)]
fn export_until_it_fails(sink: &str, output: &Path) -> Result<(), EncodeError> {
    let cancel = CancelToken::default();
    let frames = (0..90).map(|index| {
        EncodeEvent::Video(noise_frame(
            MediaTime::from_ticks(i64::from(index) * alpha2_time::TICKS_PER_SECOND / 30),
            index,
            128,
            128,
        ))
    });
    let video = VideoEncodeConfig {
        width: 128,
        height: 128,
        rate_control: VideoRateControl::bitrate(20_000_000, BitrateMode::Variable).unwrap(),
        ..av_config(48_000).video
    };
    match sink {
        "video" => {
            let mut sink = NativeVideoEncodeSink::create(output, &video)?;
            for frame in frames {
                sink.write(frame, &cancel)?;
            }
            sink.finish(&cancel)
        }
        "av" => {
            let mut sink = NativeAvEncodeSink::create(
                output,
                &AvEncodeConfig {
                    video,
                    ..av_config(48_000)
                },
            )?;
            for (index, frame) in frames.enumerate() {
                sink.write(frame, &cancel)?;
                sink.write(
                    EncodeEvent::Audio(AudioBlock {
                        start_sample: i64::try_from(index).unwrap() * 1_600,
                        sample_rate: 48_000,
                        speakers: alpha2_media::SpeakerLayout::STEREO,
                        channels: vec![vec![0.0; 1_600]; 2],
                    }),
                    &cancel,
                )?;
            }
            sink.finish(&cancel)
        }
        "copy" => {
            let source = corpus("h264-bt709-copy.mp4");
            let frame_times = (0..60)
                .map(|frame| MediaTime::from_ticks(frame * alpha2_time::TICKS_PER_SECOND / 30))
                .collect::<Vec<_>>();
            let plan = crate::plan_packet_copy(&crate::PacketCopyRequest {
                source: &alpha2_host_media::remote::SourceLocation::from(&source),
                frame_times: &frame_times,
                width: 128,
                height: 96,
                codec: NativeVideoCodec::H264,
                color: alpha2_media::ColorMetadata::EXPORT,
                output_start: MediaTime::ZERO,
                audio: Some(crate::PacketCopyAudio {
                    sample_rate: 48_000,
                    channels: 2,
                }),
                container: alpha2_media::Container::Mp4,
            })
            .expect("plan");
            assert!(plan.copies_audio());
            let copy = crate::PacketCopy::join(vec![plan]).expect("one run");
            crate::copy_packets(
                &copy,
                output,
                alpha2_media::Container::Mp4,
                crate::CopyAudio::Source,
                &cancel,
                &mut |_| {},
            )
            .map(|_| ())
            .map_err(|error| match error {
                crate::CopyError::Write(error) => error,
                other => panic!("not a failure of the output: {other}"),
            })
        }
        other => panic!("no sink {other}"),
    }
}

/// The child half of `a_write_past_the_file_size_limit_fails_the_export_and_leaves_no_partial`.
#[cfg(unix)]
#[test]
#[ignore = "run by a_write_past_the_file_size_limit_fails_the_export_and_leaves_no_partial in a child process whose file size is limited"]
fn export_into_a_file_size_limit() {
    let output = PathBuf::from(std::env::var_os("ALPHA2_FSIZE_OUTPUT").expect("run by its parent"));
    let sink = std::env::var("ALPHA2_FSIZE_SINK").expect("run by its parent");
    let error = export_until_it_fails(&sink, &output).expect_err("the export outgrew the limit");
    println!("{sink} failed: {error}");
    assert!(!output.exists(), "{sink} left an output");
    assert!(!partial_beside(&output).exists(), "{sink} left its partial");
}

/// A failed write (full disk, quota, file size limit) leaves an error that rsmpeg's `Drop` would
/// unwrap and panic on. The export fails cleanly and removes the partial instead. Each sink runs in
/// a child whose file size limit fails at the header or part-way.
#[cfg(unix)]
#[test]
fn a_write_past_the_file_size_limit_fails_the_export_and_leaves_no_partial() {
    for sink in ["video", "av", "copy"] {
        for limit in [0_u64, 16_384] {
            let output = output_path(&format!("fsize-{sink}-{limit}"));
            let _ = fs::remove_file(&output);
            let _ = fs::remove_file(partial_beside(&output));
            // An ignored SIGXFSZ stays ignored across exec, so the write fails with EFBIG instead
            // of killing the process. `ulimit -f` counts 512-byte blocks.
            let spawning = child_process_lock();
            let child = std::process::Command::new("sh")
                .args(["-c", "trap '' XFSZ; ulimit -f \"$0\" && exec \"$@\""])
                .arg((limit / 512).to_string())
                .arg(std::env::current_exe().expect("test binary"))
                .args([
                    "--exact",
                    "tests::outputs::export_into_a_file_size_limit",
                    "--ignored",
                    "--nocapture",
                    "--test-threads=1",
                ])
                .env("ALPHA2_FSIZE_OUTPUT", &output)
                .env("ALPHA2_FSIZE_SINK", sink)
                .output()
                .expect("child");
            drop(spawning);
            let stdout = String::from_utf8_lossy(&child.stdout);
            let stderr = String::from_utf8_lossy(&child.stderr);
            let _ = fs::remove_file(&output);
            let _ = fs::remove_file(partial_beside(&output));
            assert!(
                child.status.success() && stdout.contains("1 passed"),
                "{sink} at {limit} bytes: {}\n{stdout}\n{stderr}",
                child.status
            );
            assert!(!stderr.contains("panicked"), "{sink} at {limit}: {stderr}");
        }
    }
}

#[test]
fn a_file_that_appears_at_the_output_during_an_export_is_not_replaced() {
    let cancel = CancelToken::default();
    for (kind, extension) in OUTPUT_KINDS {
        let path = output_path(&format!("appeared-{kind}")).with_extension(extension);
        let _ = fs::remove_file(&path);
        let error = (|| -> Result<(), EncodeError> {
            match kind {
                "av" => {
                    let mut sink = NativeAvEncodeSink::create(&path, &av_config(48_000))?;
                    sink.write(
                        EncodeEvent::Video(rgba_frame(MediaTime::ZERO, [0; 4])),
                        &cancel,
                    )?;
                    fs::write(&path, b"someone else's").expect("appear");
                    sink.finish(&cancel)
                }
                "video" => {
                    let mut sink = NativeVideoEncodeSink::create(&path, &av_config(48_000).video)?;
                    sink.write(
                        EncodeEvent::Video(rgba_frame(MediaTime::ZERO, [0; 4])),
                        &cancel,
                    )?;
                    fs::write(&path, b"someone else's").expect("appear");
                    sink.finish(&cancel)
                }
                "wav" => {
                    let mut sink = NativeWavEncodeSink::create(&path, 48_000, 2)?;
                    sink.write_audio(&tone_block(0, 480, 48_000), &cancel)?;
                    fs::write(&path, b"someone else's").expect("appear");
                    sink.finish_audio(&cancel)
                }
                "mux" => {
                    let mut muxer = crate::mux::Muxer::open(
                        &path,
                        alpha2_media::Container::Mp4,
                        &mp4_video_encoder(),
                        ra(1, 30),
                        None,
                    )?;
                    fs::write(&path, b"someone else's").expect("appear");
                    muxer.close(&alpha2_media::CancelToken::default())
                }
                other => unreachable!("{other}"),
            }
        })()
        .expect_err("the export does not replace the file");
        assert!(error.to_string().contains("appeared"), "{kind}: {error}");
        assert_eq!(fs::read(&path).expect("kept"), b"someone else's", "{kind}");
        assert!(
            !partial_beside(&path).exists(),
            "{kind}: partial moved aside"
        );
        let EncodeError::Publish {
            kept: Some(kept), ..
        } = &error
        else {
            panic!("{kind}: {error:?}");
        };
        assert!(
            kept.exists() && fs::read(kept).expect("kept render") != b"someone else's",
            "{kind}: {}",
            kept.display()
        );
        fs::remove_file(kept).expect("cleanup");
        fs::remove_file(&path).expect("cleanup");
    }
}

fn one_frame_video(path: &Path) -> NativeVideoEncodeSink {
    let mut sink =
        NativeVideoEncodeSink::create(path, &av_config(48_000).video).expect("the sink opens");
    sink.write(
        EncodeEvent::Video(rgba_frame(MediaTime::ZERO, [40, 80, 120, 255])),
        &CancelToken::default(),
    )
    .expect("frame");
    sink
}

#[test]
fn a_publish_that_fails_keeps_the_finished_render_and_names_it() {
    let path = output_path("publish-refused").with_extension("mp4");
    let _ = fs::remove_file(&path);
    let mut sink = one_frame_video(&path);
    // EACCES: a folder whose permissions changed while the export ran.
    crate::partial::hooks::FAIL_PUBLISH_TO.set(Some((path.clone(), 13)));
    let finished = sink.finish(&CancelToken::default());
    crate::partial::hooks::FAIL_PUBLISH_TO.set(None);
    let error = finished.expect_err("the publish fails");
    let EncodeError::Publish {
        message,
        kept: Some(kept),
    } = &error
    else {
        panic!("{error:?}");
    };
    assert!(
        message.contains(&path.display().to_string()),
        "the message names the target: {message}"
    );
    assert!(
        error
            .to_string()
            .contains(&format!("kept at {}", kept.display())),
        "{error}"
    );
    assert_eq!(
        kept.file_name().and_then(|name| name.to_str()),
        path.file_stem()
            .and_then(|stem| stem.to_str())
            .map(|stem| format!("{stem}.a2kept.mp4"))
            .as_deref()
    );
    let probed = probe(kept).expect("the kept render is a whole MP4");
    assert_eq!(
        probed.selected_video_stream().expect("video").dimensions,
        Some((16, 16))
    );
    assert!(!path.exists());
    assert!(!partial_beside(&path).exists());
    drop(sink);
    assert!(kept.exists(), "dropping the sink removed the kept render");
    fs::remove_file(kept).expect("cleanup");
}

#[test]
fn an_output_folder_that_cannot_seek_is_staged_locally() {
    let path = output_path("staged").with_extension("mp4");
    let _ = fs::remove_file(&path);
    crate::partial::hooks::NOT_SEEKABLE.set(true);
    let opened = NativeVideoEncodeSink::create(&path, &av_config(48_000).video);
    crate::partial::hooks::NOT_SEEKABLE.set(false);
    let mut sink = opened.expect("the sink opens");
    let staging = sink.partial.write_path().to_owned();
    assert!(
        staging.starts_with(std::env::temp_dir()) && staging != partial_beside(&path),
        "{}",
        staging.display()
    );
    sink.write(
        EncodeEvent::Video(rgba_frame(MediaTime::ZERO, [40, 80, 120, 255])),
        &CancelToken::default(),
    )
    .expect("frame");
    sink.finish(&CancelToken::default()).expect("finish");
    let report = sink.publish_report().expect("published");
    assert!(report.staged_locally, "{report:?}");
    assert_eq!(report.method, crate::PublishMethod::RenameNoReplace);
    let probed = probe(&path).expect("the copied output is a whole MP4");
    assert_eq!(
        probed.selected_video_stream().expect("video").dimensions,
        Some((16, 16))
    );
    assert!(!staging.exists(), "the staging file was left");
    assert!(!partial_beside(&path).exists());
    fs::remove_file(&path).expect("cleanup");
}

#[test]
fn a_published_video_is_synced_before_its_rename() {
    let path = output_path("synced").with_extension("mp4");
    let _ = fs::remove_file(&path);
    let mut sink = one_frame_video(&path);
    crate::partial::hooks::EVENTS.set(Some(Vec::new()));
    let finished = sink.finish(&CancelToken::default());
    let events = crate::partial::hooks::EVENTS.take().expect("recorded");
    finished.expect("finish");
    #[cfg(unix)]
    assert_eq!(events, ["sync", "rename", "directory sync"]);
    #[cfg(not(unix))]
    assert_eq!(events, ["sync", "rename"]);
    let report = sink.publish_report().expect("published");
    assert_eq!(report.method, crate::PublishMethod::RenameNoReplace);
    assert!(!report.staged_locally && report.retries == 0, "{report:?}");
    fs::remove_file(&path).expect("cleanup");
}

#[test]
fn a_cancel_while_the_encoder_flushes_ends_cancelled() {
    use crate::partial::hooks;
    if !crate::encodes_pixels(
        &crate::codec_capabilities(),
        NativeVideoCodec::Vp9,
        alpha2_media::PixelLayout::YUV420P,
    ) {
        alpha2_test_support::skip!(
            alpha2_test_support::Capability::WebmEncode,
            "this runtime lists no VP9 encoder"
        );
        return;
    }
    let mut config = av_config(48_000);
    config.video.codec = NativeVideoCodec::Vp9;
    config.video.container = alpha2_media::Container::Webm;
    config.audio_codec = NativeAudioCodec::Opus;
    let path = output_path("cancelled-flush").with_extension("webm");
    let _ = fs::remove_file(&path);
    let sinks: [Box<dyn EncodeSink>; 2] = [
        Box::new(NativeVideoEncodeSink::create(&path, &config.video).expect("the video sink")),
        Box::new(
            NativeAvEncodeSink::create(path.with_extension("av.webm"), &config)
                .expect("the audio-video sink"),
        ),
    ];
    for (mut sink, path) in sinks
        .into_iter()
        .zip([path.clone(), path.with_extension("av.webm")])
    {
        for index in 0..12 {
            sink.write(
                EncodeEvent::Video(rgba_frame(
                    MediaTime::from_ticks(index * alpha2_time::TICKS_PER_SECOND / 30),
                    [40, 80, 120, 255],
                )),
                &CancelToken::default(),
            )
            .expect("frame");
        }
        *hooks::SLOW_SYNC.lock().expect("hook") = Some((path.clone(), 1, 0));
        let cancel = CancelToken::default();
        let token = cancel.clone();
        hooks::EVENTS.set(Some(Vec::new()));
        hooks::ON_EVENT.set(Some(Box::new(move |_| token.cancel())));
        let finished = sink.finish(&cancel);
        hooks::ON_EVENT.set(None);
        *hooks::SLOW_SYNC.lock().expect("hook") = None;
        let events = hooks::EVENTS.take().expect("recorded");
        assert!(
            matches!(finished, Err(EncodeError::Cancelled)),
            "{finished:?}"
        );
        assert_eq!(
            events,
            ["periodic sync"],
            "packets were written after the cancel"
        );
        assert!(!path.exists() && !partial_beside(&path).exists());
    }
}

#[cfg(unix)]
#[test]
fn a_cancelled_wav_write_whose_partial_cannot_be_removed_is_cancelled() {
    use std::os::unix::fs::PermissionsExt;
    let directory = output_path("wav-cancel-discard");
    let _ = fs::remove_dir_all(&directory);
    fs::create_dir(&directory).expect("folder");
    let mut sink =
        NativeWavEncodeSink::create(directory.join("out.wav"), 48_000, 1).expect("the WAV opens");
    let block = AudioBlock {
        start_sample: 0,
        sample_rate: 48_000,
        speakers: alpha2_media::SpeakerLayout::default_for(1).expect("mono"),
        channels: vec![vec![0.25; 16]],
    };
    sink.write_audio(&block, &CancelToken::default())
        .expect("a block");
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o555)).expect("read only");
    let cancel = CancelToken::default();
    cancel.cancel();
    let written = sink.write_audio(&block, &cancel);
    fs::set_permissions(&directory, fs::Permissions::from_mode(0o755)).expect("restore");
    drop(sink);
    let _ = fs::remove_dir_all(&directory);
    assert!(
        matches!(written, Err(EncodeError::Cancelled)),
        "{written:?}"
    );
}

#[test]
fn an_audio_encode_thread_that_panics_at_finish_fails_the_export() {
    let path = output_path("audio-thread-panics");
    let _ = fs::remove_file(&path);
    crate::encode::PANIC_NEXT_AUDIO_ENCODER_AT_FINISH.set(true);
    let mut sink = NativeAvEncodeSink::create(&path, &av_config(48_000)).expect("av sink");
    let cancel = CancelToken::default();
    sink.write(
        EncodeEvent::Video(rgba_frame(MediaTime::ZERO, [0, 0, 0, 255])),
        &cancel,
    )
    .expect("video");
    sink.write(EncodeEvent::Audio(tone_block(0, 4_096, 48_000)), &cancel)
        .expect("audio");
    let finished = sink.finish(&cancel);
    let published = path.exists();
    let _ = fs::remove_file(&path);
    assert!(
        !published
            && finished.as_ref().is_err_and(|error| error
                .to_string()
                .contains("the audio encoder panicked at finish")),
        "finish {finished:?}, published {published}"
    );
}

fn boxes_of(path: &Path) -> Vec<String> {
    let bytes = fs::read(path).expect("the file");
    let mut names = Vec::new();
    let mut at = 0;
    while at < bytes.len() {
        let size = u32::from_be_bytes(bytes[at..at + 4].try_into().expect("four bytes"));
        names.push(String::from_utf8_lossy(&bytes[at + 4..at + 8]).into_owned());
        at += usize::try_from(size).expect("a size");
    }
    names
}

fn finished(sink: &mut dyn EncodeSink) {
    let cancel = CancelToken::default();
    for frame in 0..4 {
        let pts = MediaTime::from_ticks(frame * alpha2_time::TICKS_PER_SECOND / 30);
        sink.write(
            EncodeEvent::Video(rgba_frame(pts, [9, 99, 199, 255])),
            &cancel,
        )
        .expect("frame");
    }
    sink.finish(&cancel).expect("finish");
}

#[test]
fn every_mp4_and_mov_writer_puts_the_index_first() {
    use alpha2_media::Container;
    let mut written = Vec::new();
    let mut place = |label: &str, container: Container| {
        let extension = container.extensions()[0];
        let path = output_path(&format!("front-{label}")).with_extension(extension);
        let _ = fs::remove_file(&path);
        written.push((format!("{label} in {extension}"), path.clone()));
        path
    };
    for container in [Container::Mp4, Container::Mov] {
        let mut config = av_config(48_000);
        config.video.container = container;
        let path = place("video", container);
        finished(&mut NativeVideoEncodeSink::create(&path, &config.video).expect("video"));

        let path = place("video-and-sound", container);
        let mut sink = NativeAvEncodeSink::create(&path, &config).expect("video and sound");
        sink.write(
            EncodeEvent::Audio(tone_block(0, 6_400, 48_000)),
            &CancelToken::default(),
        )
        .expect("sound");
        finished(&mut sink);

        let path = place("sound", container);
        let mut sink = crate::NativeAudioFileSink::create(
            &path,
            crate::AudioFileConfig {
                container,
                codec: crate::AudioFileCodec::Encoded {
                    codec: NativeAudioCodec::Aac,
                    bit_rate: 128_000,
                },
                sample_rate: 48_000,
                speakers: alpha2_media::SpeakerLayout::STEREO,
            },
        )
        .expect("sound");
        sink.write_audio(&tone_block(0, 6_400, 48_000), &CancelToken::default())
            .expect("block");
        sink.seal(&CancelToken::default()).expect("seal");
        sink.publish(&CancelToken::default()).expect("publish");

        let plan = super::containers::copy_into(container).expect("a copy plan");
        crate::copy_packets(
            &crate::PacketCopy::join(vec![plan]).expect("one run"),
            place("copy", container),
            container,
            crate::CopyAudio::Source,
            &CancelToken::default(),
            &mut |_| {},
        )
        .expect("copy");
    }
    if crate::encodes_pixels(
        &crate::codec_capabilities(),
        NativeVideoCodec::Vp9,
        alpha2_media::PixelLayout::YUV420P,
    ) {
        let path = place("matte", Container::Mp4);
        let config = crate::MatteEncodeConfig {
            width: 64,
            height: 64,
            frame_rate: FrameRate::new(30, 1).expect("rate"),
        };
        let mut sink = crate::NativeMatteEncodeSink::create(&path, config).expect("matte");
        sink.write_luma8(MediaTime::ZERO, &[255; 64 * 64], &CancelToken::default())
            .expect("frame");
        sink.finish(&CancelToken::default()).expect("finish");
    }
    let packets_first = written
        .iter()
        .map(|(label, path)| (label, boxes_of(path)))
        .filter(|(_, boxes)| {
            let place = |name: &str| boxes.iter().position(|found| found == name);
            place("moov").expect("moov") > place("mdat").expect("mdat")
        })
        .collect::<Vec<_>>();
    assert!(packets_first.is_empty(), "{packets_first:?}");
    for (_, path) in &written {
        assert!(probe(path).expect("probe").streams.len() <= 2);
        fs::remove_file(path).ok();
    }
}

const PACKET_BYTES: usize = 64 << 10;

fn muxer_holding(path: &Path, packets: i64, packet_bytes: usize) -> crate::mux::Muxer {
    let _ = fs::remove_file(path);
    let mut muxer = crate::mux::Muxer::open(
        path,
        alpha2_media::Container::Mp4,
        &mp4_video_encoder(),
        ra(1, 30),
        None,
    )
    .expect("the muxer opens");
    for index in 0..packets {
        let mut packet =
            alpha2_ffmpeg_bridge::packet_from_bytes(&vec![7; packet_bytes]).expect("packet");
        packet.set_pts(index);
        packet.set_dts(index);
        packet.set_flags(ffi::AV_PKT_FLAG_KEY.cast_signed());
        muxer
            .write_video(
                &mut packet,
                ra(1, 30),
                &mut crate::EncodeStageTimings::default(),
            )
            .expect("write");
    }
    muxer
}

#[test]
fn a_cancel_while_the_index_moves_removes_the_partial() {
    use std::{cell::Cell, rc::Rc};
    let path = output_path("cancelled-move");
    let mut muxer = muxer_holding(&path, 64, PACKET_BYTES);
    let cancel = CancelToken::default();
    let after_cancel = Rc::new(Cell::new(0));
    let watch = watch_encode_calls({
        let (cancel, after_cancel) = (cancel.clone(), Rc::clone(&after_cancel));
        let calls = Cell::new(0);
        move || {
            calls.set(calls.get() + 1);
            if cancel.is_cancelled() {
                after_cancel.set(after_cancel.get() + 1);
            } else if calls.get() == 10 {
                cancel.cancel();
            }
        }
    });
    let closed = muxer.close(&cancel);
    drop(watch);
    assert!(cancel.is_cancelled(), "the move took fewer than ten reads");
    assert!(matches!(closed, Err(EncodeError::Cancelled)), "{closed:?}");
    assert!(after_cancel.get() < 5, "{} calls", after_cancel.get());
    assert!(!path.exists() && !partial_beside(&path).exists());
}

#[test]
fn an_index_that_moves_syncs_as_the_export_does() {
    use crate::partial::hooks;
    let path = output_path("synced-move");
    let mut muxer = muxer_holding(&path, 64, PACKET_BYTES);
    *hooks::SLOW_SYNC.lock().expect("hook") = Some((path.clone(), 1 << 20, 0));
    hooks::EVENTS.set(Some(Vec::new()));
    let closed = muxer.close(&CancelToken::default());
    *hooks::SLOW_SYNC.lock().expect("hook") = None;
    let events = hooks::EVENTS.take().expect("recorded");
    closed.expect("close");
    fs::remove_file(&path).expect("cleanup");
    let while_moving = events.iter().filter(|event| **event == "periodic sync");
    assert!(while_moving.count() >= 3, "{events:?}");
}

#[test]
fn a_file_whose_index_did_not_move_is_refused() {
    let path = output_path("index-check");
    let atom = |name: &[u8; 4], size: u32| {
        let mut bytes = vec![0; usize::try_from(size).expect("a size")];
        bytes[..4].copy_from_slice(&size.to_be_bytes());
        bytes[4..8].copy_from_slice(name);
        bytes
    };
    let (kind, index, packets) = (atom(b"ftyp", 24), atom(b"moov", 200), atom(b"mdat", 5_000));
    let long = |length: u64| {
        let mut bytes = vec![0; 5_000];
        bytes[..4].copy_from_slice(&1_u32.to_be_bytes());
        bytes[4..8].copy_from_slice(b"mdat");
        bytes[8..16].copy_from_slice(&length.to_be_bytes());
        bytes
    };
    for (label, file, accepted) in [
        ("in order", [&kind[..], &index, &packets].concat(), true),
        (
            "a long box",
            [&kind[..], &index, &long(5_000)].concat(),
            true,
        ),
        (
            "packets first",
            [&kind[..], &packets, &index].concat(),
            false,
        ),
        (
            "cut short",
            [&kind[..], &index, &packets[..4_000]].concat(),
            false,
        ),
        (
            "a long box cut short",
            [&kind[..], &index, &long(5_001)].concat(),
            false,
        ),
        ("no index", [&kind[..], &packets].concat(), false),
        (
            "a cut header",
            [&kind[..], &index, &packets, &[0; 3]].concat(),
            false,
        ),
        ("empty", Vec::new(), false),
    ] {
        fs::write(&path, file).expect("write");
        let checked = crate::partial::check_front_index(&path);
        assert_eq!(checked.is_ok(), accepted, "{label}: {checked:?}");
    }
    fs::remove_file(&path).expect("cleanup");
}

#[test]
#[ignore = "writes 4 GiB, for a time that is read by hand"]
fn time_moving_the_index_of_a_2_gib_file() {
    use std::{cell::Cell, rc::Rc, time::Duration, time::Instant};
    let path = output_path("moved-2-gib");
    let mut muxer = muxer_holding(&path, 2_047, 1 << 20);
    let longest = Rc::new(Cell::new(Duration::ZERO));
    let started = Instant::now();
    let watch = watch_encode_calls({
        let (longest, last) = (Rc::clone(&longest), Cell::new(started));
        move || {
            let now = Instant::now();
            longest.set(longest.get().max(now - last.replace(now)));
        }
    });
    muxer.close(&CancelToken::default()).expect("close");
    drop(watch);
    let took = started.elapsed();
    fs::remove_file(&path).expect("cleanup");
    println!(
        "closed in {took:?}, at most {:?} between two beats",
        longest.get()
    );
    assert!(longest.get() < Duration::from_secs(10));
}
