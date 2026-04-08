use std::{
    fs,
    path::{Path, PathBuf},
    process::Command,
};

use blake3::Hasher;
use rscreator_core::{AssetKind, ClipTrim, LanguageTag, MediaAlignment, OutputFormat};
use serde::{Deserialize, Serialize};

use crate::{
    EngineError, LoadedProject, ProjectStore,
    narration::{
        LanguageNarration, ResolvedSegmentNarration, ResolvedSegmentSource, SpeechSynthesizer,
        Translator, resolve_narration_for_project,
    },
};

const DEFAULT_WIDTH: u32 = 1920;
const DEFAULT_HEIGHT: u32 = 1080;

#[derive(Debug, Clone)]
pub struct RenderRequest {
    project_root: PathBuf,
}

impl RenderRequest {
    pub fn new(root: impl AsRef<Path>) -> Self {
        Self {
            project_root: root.as_ref().to_path_buf(),
        }
    }

    pub fn project_root(&self) -> &Path {
        &self.project_root
    }
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct RenderSummary {
    pub project_root: PathBuf,
    pub manifest_path: PathBuf,
    pub outputs: Vec<LanguageRenderOutput>,
    pub segment_cache_hits: usize,
    pub render_cache_hits: usize,
    pub rendered_segments: usize,
    pub rendered_outputs: usize,
}

#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
pub struct LanguageRenderOutput {
    pub language: LanguageTag,
    pub output_path: PathBuf,
    pub segment_count: usize,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct CommandOutput {
    pub stdout: Vec<u8>,
    pub stderr: Vec<u8>,
    pub success: bool,
}

pub trait CommandRunner: Send + Sync {
    fn capture(&self, program: &str, args: &[String]) -> Result<CommandOutput, EngineError> {
        let output = Command::new(program).args(args).output().map_err(|error| {
            EngineError::CommandFailed {
                program: program.to_owned(),
                message: error.to_string(),
            }
        })?;
        Ok(CommandOutput {
            stdout: output.stdout,
            stderr: output.stderr,
            success: output.status.success(),
        })
    }

    fn run(&self, program: &str, args: &[String]) -> Result<(), EngineError> {
        let output = self.capture(program, args)?;
        if output.success {
            return Ok(());
        }

        Err(command_failure(program, &output))
    }
}

#[derive(Debug, Default, Clone, Copy)]
pub struct SystemCommandRunner;

impl CommandRunner for SystemCommandRunner {}

pub(crate) fn render_with_store<S, T, U, C>(
    store: &S,
    request: &RenderRequest,
    translator: &T,
    synthesizer: &U,
    command_runner: &C,
) -> Result<RenderSummary, EngineError>
where
    S: ProjectStore,
    T: Translator,
    U: SpeechSynthesizer,
    C: CommandRunner,
{
    let project = store.load(request.project_root())?;
    render_project(&project, translator, synthesizer, command_runner)
}

fn render_project<T, U, C>(
    project: &LoadedProject,
    translator: &T,
    synthesizer: &U,
    command_runner: &C,
) -> Result<RenderSummary, EngineError>
where
    T: Translator,
    U: SpeechSynthesizer,
    C: CommandRunner,
{
    if project.manifest.output.primary_format != OutputFormat::Mp4 {
        return Err(EngineError::UnsupportedRender(format!(
            "only mp4 output is currently supported, found `{:?}`",
            project.manifest.output.primary_format
        )));
    }

    let narration = resolve_narration_for_project(project, translator, synthesizer)?;
    let output_dir = project
        .workspace
        .root()
        .join(&project.manifest.output.directory);
    fs::create_dir_all(&output_dir).map_err(|source| EngineError::CreateDirectory {
        path: output_dir.clone(),
        source,
    })?;

    let mut outputs = Vec::new();
    let mut segment_cache_hits = 0;
    let mut render_cache_hits = 0;
    let mut rendered_segments = 0;
    let mut rendered_outputs = 0;

    for language in &narration.languages {
        let rendered = render_language(project, language, command_runner, &output_dir)?;
        segment_cache_hits += rendered.segment_cache_hits;
        render_cache_hits += rendered.render_cache_hits;
        rendered_segments += rendered.rendered_segments;
        rendered_outputs += rendered.rendered_output_count;
        outputs.push(LanguageRenderOutput {
            language: language.language.clone(),
            output_path: rendered.output_path,
            segment_count: rendered.segment_count,
        });
    }

    Ok(RenderSummary {
        project_root: narration.project_root,
        manifest_path: narration.manifest_path,
        outputs,
        segment_cache_hits,
        render_cache_hits,
        rendered_segments,
        rendered_outputs,
    })
}

struct RenderedLanguage {
    output_path: PathBuf,
    segment_count: usize,
    segment_cache_hits: usize,
    render_cache_hits: usize,
    rendered_segments: usize,
    rendered_output_count: usize,
}

fn render_language<C: CommandRunner>(
    project: &LoadedProject,
    language: &LanguageNarration,
    command_runner: &C,
    output_dir: &Path,
) -> Result<RenderedLanguage, EngineError> {
    let mut segment_cache_hits = 0;
    let mut rendered_segments = 0;
    let mut segment_paths = Vec::with_capacity(language.segments.len());

    for segment in &language.segments {
        let segment_path = segment_cache_path(
            &project.workspace,
            &language.language,
            segment,
            project.manifest.timing.media_alignment,
        )?;
        if cached_file_exists(&segment_path)? {
            segment_cache_hits += 1;
        } else {
            render_segment(
                command_runner,
                segment,
                &segment_path,
                project.manifest.timing.media_alignment,
            )?;
            rendered_segments += 1;
        }
        segment_paths.push(segment_path);
    }

    let render_cache_path =
        render_cache_path(&project.workspace, &language.language, &segment_paths)?;
    let output_path = output_dir.join(format!("output-{}.mp4", language.language.as_str()));
    let mut render_cache_hits = 0;
    let mut rendered_output_count = 0;

    if cached_file_exists(&render_cache_path)? {
        render_cache_hits += 1;
    } else if segment_paths.len() == 1 {
        copy_file(&segment_paths[0], &render_cache_path)?;
        rendered_output_count += 1;
    } else {
        concatenate_segments(command_runner, &segment_paths, &render_cache_path)?;
        rendered_output_count += 1;
    }

    copy_file(&render_cache_path, &output_path)?;

    Ok(RenderedLanguage {
        output_path,
        segment_count: segment_paths.len(),
        segment_cache_hits,
        render_cache_hits,
        rendered_segments,
        rendered_output_count,
    })
}

fn render_segment<C: CommandRunner>(
    command_runner: &C,
    segment: &ResolvedSegmentNarration,
    output_path: &Path,
    media_alignment: MediaAlignment,
) -> Result<(), EngineError> {
    match &segment.source {
        ResolvedSegmentSource::Slide {
            asset_kind,
            asset_path,
            ..
        } => match asset_kind {
            AssetKind::Image => {
                let audio = segment.audio.as_ref().ok_or_else(|| {
                    EngineError::InvalidNarration(format!(
                        "slide segment `{}` requires resolved audio before rendering",
                        segment.segment_id
                    ))
                })?;
                render_image_segment(command_runner, asset_path, audio.path(), output_path)
            }
            AssetKind::Video => render_video_segment(
                command_runner,
                VideoSegmentRenderSpec {
                    video_path: asset_path,
                    trim: None,
                    narration_audio_path: segment.audio.as_ref().map(AudioPath::path),
                    output_path,
                    media_alignment,
                },
            ),
            AssetKind::Pdf => Err(EngineError::UnsupportedRender(format!(
                "PDF assets must be expanded during `rscreator sync` before rendering: `{}`",
                asset_path.display()
            ))),
        },
        ResolvedSegmentSource::SourceClip { path, trim } => render_video_segment(
            command_runner,
            VideoSegmentRenderSpec {
                video_path: path,
                trim: *trim,
                narration_audio_path: segment.audio.as_ref().map(AudioPath::path),
                output_path,
                media_alignment,
            },
        ),
    }
}

#[derive(Debug, Clone, Copy)]
struct VideoSegmentRenderSpec<'a> {
    video_path: &'a Path,
    trim: Option<ClipTrim>,
    narration_audio_path: Option<&'a Path>,
    output_path: &'a Path,
    media_alignment: MediaAlignment,
}

#[derive(Debug, Clone, Copy)]
enum SupplementalAudio<'a> {
    Narration(&'a Path),
    Silence,
}

fn render_video_segment<C: CommandRunner>(
    command_runner: &C,
    input: VideoSegmentRenderSpec<'_>,
) -> Result<(), EngineError> {
    let parent = input.output_path.parent().ok_or_else(|| {
        EngineError::UnsupportedRender(format!(
            "segment path `{}` has no parent",
            input.output_path.display()
        ))
    })?;
    fs::create_dir_all(parent).map_err(|source| EngineError::CreateCacheDirectory {
        path: parent.to_path_buf(),
        source,
    })?;

    let scale_filter = format!(
        "scale={DEFAULT_WIDTH}:{DEFAULT_HEIGHT}:force_original_aspect_ratio=decrease,pad={DEFAULT_WIDTH}:{DEFAULT_HEIGHT}:(ow-iw)/2:(oh-ih)/2,setsar=1"
    );
    let video_info = probe_video_info(command_runner, input.video_path)?;
    let source_duration = input
        .trim
        .map(ClipTrim::duration_seconds)
        .unwrap_or(video_info.duration_seconds);
    let target_duration = match (input.media_alignment, input.narration_audio_path) {
        (MediaAlignment::Slide, Some(audio_path)) => {
            probe_media_duration(command_runner, audio_path)?
        }
        _ => source_duration,
    };

    let supplemental_audio = match input.narration_audio_path {
        Some(path) => Some(SupplementalAudio::Narration(path)),
        None if !video_info.has_embedded_audio => Some(SupplementalAudio::Silence),
        None => None,
    };

    let mut args = vec!["-y".to_owned()];
    if input.media_alignment == MediaAlignment::Slide && input.narration_audio_path.is_some() {
        args.push("-stream_loop".to_owned());
        args.push("-1".to_owned());
    }
    if let Some(trim) = input.trim {
        args.push("-ss".to_owned());
        args.push(trim.start.as_ffmpeg());
        args.push("-t".to_owned());
        args.push(format!("{:.3}", trim.duration_seconds()));
    }
    args.push("-i".to_owned());
    args.push(input.video_path.display().to_string());
    if let Some(audio) = supplemental_audio {
        match audio {
            SupplementalAudio::Narration(path) => {
                args.push("-i".to_owned());
                args.push(path.display().to_string());
            }
            SupplementalAudio::Silence => {
                args.push("-f".to_owned());
                args.push("lavfi".to_owned());
                args.push("-i".to_owned());
                args.push("anullsrc=channel_layout=stereo:sample_rate=48000".to_owned());
            }
        }
    }

    let mut filters = vec![format!("[0:v]{scale_filter}[v]")];
    let audio_map = match supplemental_audio {
        Some(SupplementalAudio::Narration(_)) if video_info.has_embedded_audio => {
            let duration_mode = match input.media_alignment {
                MediaAlignment::Video => "first",
                MediaAlignment::Slide => "shortest",
            };
            filters.push(format!(
                "[0:a:0][1:a:0]amix=inputs=2:duration={duration_mode}:dropout_transition=0[a]"
            ));
            "[a]".to_owned()
        }
        Some(SupplementalAudio::Narration(_)) => "1:a:0".to_owned(),
        Some(SupplementalAudio::Silence) => "1:a:0".to_owned(),
        None => "0:a:0".to_owned(),
    };

    args.push("-filter_complex".to_owned());
    args.push(filters.join(";"));
    args.push("-map".to_owned());
    args.push("[v]".to_owned());
    args.push("-map".to_owned());
    args.push(audio_map);
    args.push("-c:v".to_owned());
    args.push("libx264".to_owned());
    args.push("-c:a".to_owned());
    args.push("aac".to_owned());
    args.push("-b:a".to_owned());
    args.push("192k".to_owned());
    args.push("-pix_fmt".to_owned());
    args.push("yuv420p".to_owned());
    args.push("-t".to_owned());
    args.push(format!("{target_duration:.2}"));
    args.push(input.output_path.display().to_string());
    command_runner.run("ffmpeg", &args)
}

fn render_image_segment<C: CommandRunner>(
    command_runner: &C,
    image_path: &Path,
    audio_path: &Path,
    output_path: &Path,
) -> Result<(), EngineError> {
    let parent = output_path.parent().ok_or_else(|| {
        EngineError::UnsupportedRender(format!(
            "segment path `{}` has no parent",
            output_path.display()
        ))
    })?;
    fs::create_dir_all(parent).map_err(|source| EngineError::CreateCacheDirectory {
        path: parent.to_path_buf(),
        source,
    })?;

    let scale_filter = format!(
        "scale={DEFAULT_WIDTH}:{DEFAULT_HEIGHT}:force_original_aspect_ratio=decrease,pad={DEFAULT_WIDTH}:{DEFAULT_HEIGHT}:(ow-iw)/2:(oh-ih)/2,setsar=1"
    );
    let args = vec![
        "-y".to_owned(),
        "-loop".to_owned(),
        "1".to_owned(),
        "-i".to_owned(),
        image_path.display().to_string(),
        "-i".to_owned(),
        audio_path.display().to_string(),
        "-vf".to_owned(),
        scale_filter,
        "-c:v".to_owned(),
        "libx264".to_owned(),
        "-tune".to_owned(),
        "stillimage".to_owned(),
        "-c:a".to_owned(),
        "aac".to_owned(),
        "-b:a".to_owned(),
        "192k".to_owned(),
        "-pix_fmt".to_owned(),
        "yuv420p".to_owned(),
        "-shortest".to_owned(),
        output_path.display().to_string(),
    ];
    command_runner.run("ffmpeg", &args)
}

fn segment_cache_path(
    workspace: &rscreator_core::WorkspacePaths,
    language: &LanguageTag,
    segment: &ResolvedSegmentNarration,
    media_alignment: MediaAlignment,
) -> Result<PathBuf, EngineError> {
    let mut hasher = Hasher::new();
    hasher.update(b"segment-v3");
    hasher.update(&fs::read(segment.source.asset_path()).map_err(|source| {
        EngineError::ReadCacheFile {
            path: segment.source.asset_path().to_path_buf(),
            source,
        }
    })?);
    if let Some(audio) = &segment.audio {
        hasher.update(
            &fs::read(audio.path()).map_err(|source| EngineError::ReadCacheFile {
                path: audio.path().to_path_buf(),
                source,
            })?,
        );
    } else {
        hasher.update(b"source-audio");
    }
    if let Some(text) = segment.text.text() {
        hasher.update(text.as_bytes());
    }
    match &segment.source {
        ResolvedSegmentSource::Slide {
            asset_kind,
            slide_id,
            ..
        } => {
            hasher.update(b"slide");
            hasher.update(slide_id.as_str().as_bytes());
            if *asset_kind == AssetKind::Video {
                hasher.update(media_alignment.as_str().as_bytes());
            }
        }
        ResolvedSegmentSource::SourceClip { trim, .. } => {
            hasher.update(b"source-clip");
            if let Some(trim) = trim {
                hasher.update(trim.start.as_ffmpeg().as_bytes());
                hasher.update(trim.end.as_ffmpeg().as_bytes());
            }
            hasher.update(media_alignment.as_str().as_bytes());
        }
    }
    let hash = hasher.finalize().to_hex().to_string();
    Ok(workspace
        .segment_cache_dir()
        .join(language.as_str())
        .join(format!("{hash}.mp4")))
}

fn concatenate_segments<C: CommandRunner>(
    command_runner: &C,
    segment_paths: &[PathBuf],
    output_path: &Path,
) -> Result<(), EngineError> {
    let parent = output_path.parent().ok_or_else(|| {
        EngineError::UnsupportedRender(format!(
            "render path `{}` has no parent",
            output_path.display()
        ))
    })?;
    fs::create_dir_all(parent).map_err(|source| EngineError::CreateCacheDirectory {
        path: parent.to_path_buf(),
        source,
    })?;

    let concat_list_path = parent.join(format!(
        "{}.concat.txt",
        output_path
            .file_stem()
            .and_then(|stem| stem.to_str())
            .unwrap_or("segments")
    ));
    let concat_list = segment_paths
        .iter()
        .map(|segment| format!("file '{}'\n", escape_concat_path(segment)))
        .collect::<String>();
    fs::write(&concat_list_path, concat_list).map_err(|source| EngineError::WriteCacheFile {
        path: concat_list_path.clone(),
        source,
    })?;

    let args = vec![
        "-y".to_owned(),
        "-f".to_owned(),
        "concat".to_owned(),
        "-safe".to_owned(),
        "0".to_owned(),
        "-i".to_owned(),
        concat_list_path.display().to_string(),
        "-c".to_owned(),
        "copy".to_owned(),
        output_path.display().to_string(),
    ];
    let result = command_runner.run("ffmpeg", &args);
    let _ = fs::remove_file(&concat_list_path);
    result
}

fn render_cache_path(
    workspace: &rscreator_core::WorkspacePaths,
    language: &LanguageTag,
    segment_paths: &[PathBuf],
) -> Result<PathBuf, EngineError> {
    let mut hasher = Hasher::new();
    hasher.update(b"render-v1");
    for segment in segment_paths {
        hasher.update(
            &fs::read(segment).map_err(|source| EngineError::ReadCacheFile {
                path: segment.clone(),
                source,
            })?,
        );
    }
    let hash = hasher.finalize().to_hex().to_string();
    Ok(workspace
        .render_cache_dir()
        .join(language.as_str())
        .join(format!("{hash}.mp4")))
}

#[derive(Debug, Clone, Copy, PartialEq)]
struct VideoInfo {
    duration_seconds: f64,
    has_embedded_audio: bool,
}

fn probe_video_info<C: CommandRunner>(
    command_runner: &C,
    video_path: &Path,
) -> Result<VideoInfo, EngineError> {
    Ok(VideoInfo {
        duration_seconds: probe_media_duration(command_runner, video_path)?,
        has_embedded_audio: probe_has_audio_stream(command_runner, video_path)?,
    })
}

fn probe_media_duration<C: CommandRunner>(
    command_runner: &C,
    media_path: &Path,
) -> Result<f64, EngineError> {
    let output = capture_success(
        command_runner,
        "ffprobe",
        &[
            "-v".to_owned(),
            "error".to_owned(),
            "-show_entries".to_owned(),
            "format=duration".to_owned(),
            "-of".to_owned(),
            "default=noprint_wrappers=1:nokey=1".to_owned(),
            media_path.display().to_string(),
        ],
    )?;
    let duration = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let seconds = duration.parse::<f64>().map_err(|_| {
        EngineError::UnsupportedRender(format!(
            "failed to parse ffprobe duration for `{}` from `{duration}`",
            media_path.display()
        ))
    })?;
    if !seconds.is_finite() || seconds <= 0.0 {
        return Err(EngineError::UnsupportedRender(format!(
            "ffprobe reported a non-positive duration for `{}`",
            media_path.display()
        )));
    }
    Ok(seconds)
}

fn probe_has_audio_stream<C: CommandRunner>(
    command_runner: &C,
    media_path: &Path,
) -> Result<bool, EngineError> {
    let output = capture_success(
        command_runner,
        "ffprobe",
        &[
            "-v".to_owned(),
            "error".to_owned(),
            "-show_entries".to_owned(),
            "stream=codec_type".to_owned(),
            "-of".to_owned(),
            "default=noprint_wrappers=1:nokey=1".to_owned(),
            media_path.display().to_string(),
        ],
    )?;
    Ok(String::from_utf8_lossy(&output.stdout)
        .lines()
        .any(|line| line.trim() == "audio"))
}

fn capture_success<C: CommandRunner>(
    command_runner: &C,
    program: &str,
    args: &[String],
) -> Result<CommandOutput, EngineError> {
    let output = command_runner.capture(program, args)?;
    if output.success {
        return Ok(output);
    }

    Err(command_failure(program, &output))
}

fn command_failure(program: &str, output: &CommandOutput) -> EngineError {
    let stderr = String::from_utf8_lossy(&output.stderr).trim().to_owned();
    let stdout = String::from_utf8_lossy(&output.stdout).trim().to_owned();
    let message = if !stderr.is_empty() { stderr } else { stdout };
    EngineError::CommandFailed {
        program: program.to_owned(),
        message,
    }
}

fn cached_file_exists(path: &Path) -> Result<bool, EngineError> {
    let metadata = match fs::metadata(path) {
        Ok(metadata) => metadata,
        Err(error) if error.kind() == std::io::ErrorKind::NotFound => return Ok(false),
        Err(source) => {
            return Err(EngineError::ReadCacheFile {
                path: path.to_path_buf(),
                source,
            });
        }
    };
    Ok(metadata.len() > 0)
}

fn copy_file(source: &Path, destination: &Path) -> Result<(), EngineError> {
    let parent = destination.parent().ok_or_else(|| {
        EngineError::UnsupportedRender(format!(
            "output path `{}` has no parent",
            destination.display()
        ))
    })?;
    fs::create_dir_all(parent).map_err(|source| EngineError::CreateDirectory {
        path: parent.to_path_buf(),
        source,
    })?;
    fs::copy(source, destination).map_err(|source| EngineError::WriteCacheFile {
        path: destination.to_path_buf(),
        source,
    })?;
    Ok(())
}

fn escape_concat_path(path: &Path) -> String {
    path.display().to_string().replace('\'', "'\\''")
}

trait AudioPath {
    fn path(&self) -> &Path;
}

impl AudioPath for crate::ResolvedAudio {
    fn path(&self) -> &Path {
        match self {
            Self::Prerecorded { path } | Self::Synthesized { path, .. } => path.as_path(),
        }
    }
}

#[cfg(test)]
mod tests {
    use std::{fs, path::PathBuf, sync::Mutex};

    use tempfile::tempdir;

    use rscreator_core::{LanguageTag, MediaAlignment, ProjectManifest};

    use crate::{
        ProjectRepository, SpeechRequest, SpeechSynthesizer, TranslationRequest, Translator,
    };

    use super::{CommandOutput, CommandRunner, EngineError, RenderRequest, render_with_store};

    #[derive(Default)]
    struct NoopTranslator;

    impl Translator for NoopTranslator {
        fn translate(&self, _request: &TranslationRequest) -> Result<String, EngineError> {
            Err(EngineError::Provider {
                kind: "translation",
                message: "unexpected translation call".to_owned(),
            })
        }
    }

    #[derive(Default)]
    struct NoopSpeechSynthesizer;

    impl SpeechSynthesizer for NoopSpeechSynthesizer {
        fn synthesize(&self, _request: &SpeechRequest) -> Result<Vec<u8>, EngineError> {
            Err(EngineError::Provider {
                kind: "speech",
                message: "unexpected speech call".to_owned(),
            })
        }
    }

    #[derive(Default)]
    struct MockCommandRunner {
        calls: Mutex<Vec<(String, Vec<String>)>>,
    }

    impl CommandRunner for MockCommandRunner {
        fn run(&self, program: &str, args: &[String]) -> Result<(), EngineError> {
            self.calls
                .lock()
                .expect("lock calls")
                .push((program.to_owned(), args.to_vec()));
            if let Some(output_path) = args.last() {
                let output_path = PathBuf::from(output_path);
                if let Some(parent) = output_path.parent() {
                    fs::create_dir_all(parent).expect("create mock output directory");
                }
                fs::write(output_path, "video").expect("write mock output");
            }
            Ok(())
        }

        fn capture(&self, program: &str, args: &[String]) -> Result<CommandOutput, EngineError> {
            self.calls
                .lock()
                .expect("lock calls")
                .push((program.to_owned(), args.to_vec()));

            let last_arg = args.last().cloned().unwrap_or_default();
            let stdout = if args.iter().any(|arg| arg == "format=duration") {
                if last_arg.ends_with(".wav") {
                    b"9.50\n".to_vec()
                } else {
                    b"4.20\n".to_vec()
                }
            } else if args.iter().any(|arg| arg == "stream=codec_type") {
                if last_arg.ends_with("mute.mp4") {
                    b"video\n".to_vec()
                } else {
                    b"video\naudio\n".to_vec()
                }
            } else {
                Vec::new()
            };

            Ok(CommandOutput {
                stdout,
                stderr: Vec::new(),
                success: true,
            })
        }
    }

    fn setup_render_project() -> tempfile::TempDir {
        let temp_dir = tempdir().expect("create tempdir");
        ProjectRepository::initialize(temp_dir.path(), "Demo").expect("initialize project");
        let slides_dir = temp_dir.path().join("assets/slides");
        fs::write(slides_dir.join("slide1.png"), "image-1").expect("write slide 1");
        fs::write(slides_dir.join("slide2.png"), "image-2").expect("write slide 2");
        fs::write(slides_dir.join("slide1.wav"), "audio-1").expect("write audio 1");
        fs::write(slides_dir.join("slide2.wav"), "audio-2").expect("write audio 2");

        let mut manifest = ProjectManifest::starter("Demo");
        manifest.slides = vec![
            rscreator_core::SlideSpec {
                id: rscreator_core::SlideId::new("slide1").expect("valid slide id"),
                asset: rscreator_core::AssetRef {
                    id: rscreator_core::AssetId::new("asset1").expect("valid asset id"),
                    kind: rscreator_core::AssetKind::Image,
                    path: "assets/slides/slide1.png".to_owned(),
                },
                narration: rscreator_core::SlideNarration {
                    audio_overrides: [(
                        LanguageTag::new("en").expect("valid language"),
                        "assets/slides/slide1.wav".to_owned(),
                    )]
                    .into_iter()
                    .collect(),
                    ..rscreator_core::SlideNarration::default()
                },
            },
            rscreator_core::SlideSpec {
                id: rscreator_core::SlideId::new("slide2").expect("valid slide id"),
                asset: rscreator_core::AssetRef {
                    id: rscreator_core::AssetId::new("asset2").expect("valid asset id"),
                    kind: rscreator_core::AssetKind::Image,
                    path: "assets/slides/slide2.png".to_owned(),
                },
                narration: rscreator_core::SlideNarration {
                    audio_overrides: [(
                        LanguageTag::new("en").expect("valid language"),
                        "assets/slides/slide2.wav".to_owned(),
                    )]
                    .into_iter()
                    .collect(),
                    ..rscreator_core::SlideNarration::default()
                },
            },
        ];
        ProjectRepository::save_manifest(
            &rscreator_core::WorkspacePaths::new(temp_dir.path()),
            &manifest,
        )
        .expect("save manifest");

        temp_dir
    }

    #[test]
    fn render_uses_ffmpeg_commands_and_caches_segments() {
        let temp_dir = setup_render_project();
        let command_runner = MockCommandRunner::default();

        let first = render_with_store(
            &ProjectRepository,
            &RenderRequest::new(temp_dir.path()),
            &NoopTranslator,
            &NoopSpeechSynthesizer,
            &command_runner,
        )
        .expect("render project");
        let second = render_with_store(
            &ProjectRepository,
            &RenderRequest::new(temp_dir.path()),
            &NoopTranslator,
            &NoopSpeechSynthesizer,
            &command_runner,
        )
        .expect("render project again");

        assert_eq!(first.rendered_segments, 2);
        assert_eq!(first.rendered_outputs, 1);
        assert_eq!(first.segment_cache_hits, 0);
        assert_eq!(second.segment_cache_hits, 2);
        assert_eq!(second.render_cache_hits, 1);
        assert_eq!(command_runner.calls.lock().expect("lock calls").len(), 3);
        assert!(first.outputs[0].output_path.exists());
        assert_eq!(first.outputs[0].segment_count, 2);
    }

    #[test]
    fn render_supports_video_assets() {
        let temp_dir = tempdir().expect("create tempdir");
        ProjectRepository::initialize(temp_dir.path(), "Demo").expect("initialize project");
        let slides_dir = temp_dir.path().join("assets/slides");
        fs::write(slides_dir.join("clip.mp4"), "video").expect("write video");
        fs::write(slides_dir.join("clip.wav"), "audio").expect("write audio");

        let mut manifest = ProjectManifest::starter("Demo");
        manifest.slides = vec![rscreator_core::SlideSpec {
            id: rscreator_core::SlideId::new("clip").expect("valid slide id"),
            asset: rscreator_core::AssetRef {
                id: rscreator_core::AssetId::new("clip-asset").expect("valid asset id"),
                kind: rscreator_core::AssetKind::Video,
                path: "assets/slides/clip.mp4".to_owned(),
            },
            narration: rscreator_core::SlideNarration {
                audio_overrides: [(
                    LanguageTag::new("en").expect("valid language"),
                    "assets/slides/clip.wav".to_owned(),
                )]
                .into_iter()
                .collect(),
                ..rscreator_core::SlideNarration::default()
            },
        }];
        ProjectRepository::save_manifest(
            &rscreator_core::WorkspacePaths::new(temp_dir.path()),
            &manifest,
        )
        .expect("save manifest");

        let command_runner = MockCommandRunner::default();
        let summary = render_with_store(
            &ProjectRepository,
            &RenderRequest::new(temp_dir.path()),
            &NoopTranslator,
            &NoopSpeechSynthesizer,
            &command_runner,
        )
        .expect("render should succeed");

        let calls = command_runner.calls.lock().expect("lock calls");
        assert_eq!(summary.rendered_segments, 1);
        let ffmpeg_call = calls
            .iter()
            .find(|(program, _)| program == "ffmpeg")
            .expect("ffmpeg call should be recorded");
        assert_eq!(ffmpeg_call.0, "ffmpeg");
        assert!(ffmpeg_call.1.starts_with(&[
            "-y".to_owned(),
            "-i".to_owned(),
            slides_dir.join("clip.mp4").display().to_string(),
        ]));
        assert!(ffmpeg_call.1.contains(&"-t".to_owned()));
        assert!(ffmpeg_call.1.contains(&"4.20".to_owned()));
        assert!(
            ffmpeg_call
                .1
                .iter()
                .any(|arg| arg.contains("amix=inputs=2:duration=first:dropout_transition=0[a]"))
        );
    }

    #[test]
    fn render_can_align_video_to_narration_duration() {
        let temp_dir = tempdir().expect("create tempdir");
        ProjectRepository::initialize(temp_dir.path(), "Demo").expect("initialize project");
        let slides_dir = temp_dir.path().join("assets/slides");
        fs::write(slides_dir.join("clip.mp4"), "video").expect("write video");
        fs::write(slides_dir.join("clip.wav"), "audio").expect("write audio");

        let mut manifest = ProjectManifest::starter("Demo");
        manifest.timing.media_alignment = MediaAlignment::Slide;
        manifest.slides = vec![rscreator_core::SlideSpec {
            id: rscreator_core::SlideId::new("clip").expect("valid slide id"),
            asset: rscreator_core::AssetRef {
                id: rscreator_core::AssetId::new("clip-asset").expect("valid asset id"),
                kind: rscreator_core::AssetKind::Video,
                path: "assets/slides/clip.mp4".to_owned(),
            },
            narration: rscreator_core::SlideNarration {
                audio_overrides: [(
                    LanguageTag::new("en").expect("valid language"),
                    "assets/slides/clip.wav".to_owned(),
                )]
                .into_iter()
                .collect(),
                ..rscreator_core::SlideNarration::default()
            },
        }];
        ProjectRepository::save_manifest(
            &rscreator_core::WorkspacePaths::new(temp_dir.path()),
            &manifest,
        )
        .expect("save manifest");

        let command_runner = MockCommandRunner::default();
        let summary = render_with_store(
            &ProjectRepository,
            &RenderRequest::new(temp_dir.path()),
            &NoopTranslator,
            &NoopSpeechSynthesizer,
            &command_runner,
        )
        .expect("render should succeed");

        let calls = command_runner.calls.lock().expect("lock calls");
        assert_eq!(summary.rendered_segments, 1);
        let ffmpeg_call = calls
            .iter()
            .find(|(program, _)| program == "ffmpeg")
            .expect("ffmpeg call should be recorded");
        assert!(ffmpeg_call.1.starts_with(&[
            "-y".to_owned(),
            "-stream_loop".to_owned(),
            "-1".to_owned(),
            "-i".to_owned(),
            slides_dir.join("clip.mp4").display().to_string(),
        ]));
        assert!(ffmpeg_call.1.contains(&"9.50".to_owned()));
        assert!(
            ffmpeg_call
                .1
                .iter()
                .any(|arg| arg.contains("amix=inputs=2:duration=shortest:dropout_transition=0[a]"))
        );
    }

    #[test]
    fn render_supports_trimmed_source_clip_timeline_items() {
        let temp_dir = tempdir().expect("create tempdir");
        ProjectRepository::initialize(temp_dir.path(), "Demo").expect("initialize project");
        let clips_dir = temp_dir.path().join("assets/clips");
        fs::create_dir_all(&clips_dir).expect("create clips directory");
        fs::write(clips_dir.join("clip.mp4"), "video").expect("write clip");

        let mut manifest = ProjectManifest::starter("Demo");
        manifest.timeline = vec![rscreator_core::TimelineItem::SourceClip(
            rscreator_core::SourceClipSpec {
                id: rscreator_core::SegmentId::new("clip-segment").expect("valid segment id"),
                path: "assets/clips/clip.mp4".to_owned(),
                trim: Some(rscreator_core::ClipTrim {
                    start: rscreator_core::MediaTimestamp::try_from("00:00:01.000".to_owned())
                        .expect("valid timestamp"),
                    end: rscreator_core::MediaTimestamp::try_from("00:00:03.500".to_owned())
                        .expect("valid timestamp"),
                }),
                narration: rscreator_core::SlideNarration::default(),
            },
        )];
        ProjectRepository::save_manifest(
            &rscreator_core::WorkspacePaths::new(temp_dir.path()),
            &manifest,
        )
        .expect("save manifest");

        let command_runner = MockCommandRunner::default();
        let summary = render_with_store(
            &ProjectRepository,
            &RenderRequest::new(temp_dir.path()),
            &NoopTranslator,
            &NoopSpeechSynthesizer,
            &command_runner,
        )
        .expect("render should succeed");

        let clip_path = clips_dir.join("clip.mp4").display().to_string();
        let calls = command_runner.calls.lock().expect("lock calls");
        let ffmpeg_call = calls
            .iter()
            .find(|(program, args)| program == "ffmpeg" && args.iter().any(|arg| arg == &clip_path))
            .expect("ffmpeg clip render call should be recorded");
        assert_eq!(summary.rendered_segments, 1);
        assert_eq!(summary.outputs[0].segment_count, 1);
        assert!(ffmpeg_call.1.starts_with(&[
            "-y".to_owned(),
            "-ss".to_owned(),
            "00:00:01.000".to_owned(),
            "-t".to_owned(),
            "2.500".to_owned(),
            "-i".to_owned(),
            clip_path,
        ]));
        assert!(!ffmpeg_call.1.contains(&"-stream_loop".to_owned()));
        assert_eq!(ffmpeg_call.1.iter().filter(|arg| *arg == "-i").count(), 1);
        assert!(ffmpeg_call.1.contains(&"0:a:0".to_owned()));
    }

    #[test]
    fn render_injects_silence_for_mute_source_clip_segments() {
        let temp_dir = tempdir().expect("create tempdir");
        ProjectRepository::initialize(temp_dir.path(), "Demo").expect("initialize project");
        let clips_dir = temp_dir.path().join("assets/clips");
        fs::create_dir_all(&clips_dir).expect("create clips directory");
        fs::write(clips_dir.join("mute.mp4"), "video").expect("write clip");

        let mut manifest = ProjectManifest::starter("Demo");
        manifest.timeline = vec![rscreator_core::TimelineItem::SourceClip(
            rscreator_core::SourceClipSpec {
                id: rscreator_core::SegmentId::new("mute-segment").expect("valid segment id"),
                path: "assets/clips/mute.mp4".to_owned(),
                trim: None,
                narration: rscreator_core::SlideNarration::default(),
            },
        )];
        ProjectRepository::save_manifest(
            &rscreator_core::WorkspacePaths::new(temp_dir.path()),
            &manifest,
        )
        .expect("save manifest");

        let command_runner = MockCommandRunner::default();
        render_with_store(
            &ProjectRepository,
            &RenderRequest::new(temp_dir.path()),
            &NoopTranslator,
            &NoopSpeechSynthesizer,
            &command_runner,
        )
        .expect("render should succeed");

        let clip_path = clips_dir.join("mute.mp4").display().to_string();
        let calls = command_runner.calls.lock().expect("lock calls");
        let ffmpeg_call = calls
            .iter()
            .find(|(program, args)| program == "ffmpeg" && args.iter().any(|arg| arg == &clip_path))
            .expect("ffmpeg clip render call should be recorded");
        assert!(ffmpeg_call.1.windows(4).any(|window| {
            window
                == [
                    "-f".to_owned(),
                    "lavfi".to_owned(),
                    "-i".to_owned(),
                    "anullsrc=channel_layout=stereo:sample_rate=48000".to_owned(),
                ]
        }));
        assert!(ffmpeg_call.1.contains(&"1:a:0".to_owned()));
    }

    #[test]
    fn render_rejects_pdf_assets_for_now() {
        let temp_dir = tempdir().expect("create tempdir");
        ProjectRepository::initialize(temp_dir.path(), "Demo").expect("initialize project");
        let slides_dir = temp_dir.path().join("assets/slides");
        fs::write(slides_dir.join("doc.pdf"), "pdf").expect("write pdf");
        fs::write(slides_dir.join("doc.wav"), "audio").expect("write audio");

        let mut manifest = ProjectManifest::starter("Demo");
        manifest.slides = vec![rscreator_core::SlideSpec {
            id: rscreator_core::SlideId::new("doc").expect("valid slide id"),
            asset: rscreator_core::AssetRef {
                id: rscreator_core::AssetId::new("doc-asset").expect("valid asset id"),
                kind: rscreator_core::AssetKind::Pdf,
                path: "assets/slides/doc.pdf".to_owned(),
            },
            narration: rscreator_core::SlideNarration {
                audio_overrides: [(
                    LanguageTag::new("en").expect("valid language"),
                    "assets/slides/doc.wav".to_owned(),
                )]
                .into_iter()
                .collect(),
                ..rscreator_core::SlideNarration::default()
            },
        }];
        ProjectRepository::save_manifest(
            &rscreator_core::WorkspacePaths::new(temp_dir.path()),
            &manifest,
        )
        .expect("save manifest");

        let error = render_with_store(
            &ProjectRepository,
            &RenderRequest::new(temp_dir.path()),
            &NoopTranslator,
            &NoopSpeechSynthesizer,
            &MockCommandRunner::default(),
        )
        .expect_err("render should fail");

        assert!(
            error
                .to_string()
                .contains("must be expanded during `rscreator sync` before rendering")
        );
    }
}
