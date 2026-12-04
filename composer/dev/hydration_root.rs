use std::fs;
use std::io;
use std::path::{Component, Path, PathBuf};

use cap_std::ambient_authority;
use cap_std::fs::{
    Dir, DirBuilder, DirBuilderExt as _, Metadata, MetadataExt as _, Permissions,
    PermissionsExt as _,
};

use super::DevError;

#[derive(Clone, Copy, Debug, Eq, PartialEq)]
struct DirectoryIdentity {
    device: u64,
    inode: u64,
    mode: u32,
}

impl DirectoryIdentity {
    fn capture(metadata: &Metadata) -> Result<Self, String> {
        if metadata.is_symlink() {
            return Err("symlink is forbidden".to_owned());
        }
        if !metadata.is_dir() {
            return Err("expected a real directory".to_owned());
        }
        Ok(Self {
            device: metadata.dev(),
            inode: metadata.ino(),
            mode: metadata.mode(),
        })
    }

    fn verify(self, metadata: &Metadata) -> Result<(), String> {
        if Self::capture(metadata)? == self {
            Ok(())
        } else {
            Err("filesystem identity or mode changed".to_owned())
        }
    }

    fn verify_object(self, metadata: &Metadata) -> Result<(), String> {
        let current = Self::capture(metadata)?;
        if current.device == self.device && current.inode == self.inode {
            Ok(())
        } else {
            Err("filesystem object identity changed".to_owned())
        }
    }
}

pub(super) struct HydrationRootProof {
    project_root: PathBuf,
    root: Dir,
    root_identity: DirectoryIdentity,
    chain: Vec<(PathBuf, DirectoryIdentity)>,
    runtime_root: PathBuf,
    runtime: Dir,
    runtime_identity: DirectoryIdentity,
}

impl HydrationRootProof {
    fn verify(&self) -> Result<(), String> {
        let ambient = fs::symlink_metadata(&self.project_root)
            .map(Metadata::from_just_metadata)
            .map_err(|error| format!("inspect project root path: {error}"))?;
        self.root_identity.verify(&ambient)?;
        let opened_root = self
            .root
            .dir_metadata()
            .map_err(|error| format!("inspect project root handle: {error}"))?;
        self.root_identity.verify(&opened_root)?;
        for (relative, identity) in &self.chain {
            let metadata = self.root.symlink_metadata(relative).map_err(|error| {
                format!(
                    "inspect runtime directory {}: {error}",
                    self.project_root.join(relative).display()
                )
            })?;
            identity.verify(&metadata)?;
        }
        let opened_runtime = self
            .runtime
            .dir_metadata()
            .map_err(|error| format!("inspect runtime root handle: {error}"))?;
        self.runtime_identity.verify(&opened_runtime)
    }

    pub(super) fn verify_empty_before_pull(&self) -> Result<(), DevError> {
        self.verify().map_err(|reason| {
            hydration_path_error(
                "dev-runtime-hydration-path-raced",
                &self.runtime_root,
                format!("runtime changed before Shopify theme pull: {reason}"),
            )
        })?;
        let mut entries = self.runtime.entries().map_err(|error| {
            hydration_path_error(
                "dev-runtime-hydration-path-unsafe",
                &self.runtime_root,
                format!("inspect empty runtime before Shopify theme pull: {error}"),
            )
        })?;
        match entries.next() {
            None => {}
            Some(Ok(_)) => {
                return Err(hydration_path_error(
                    "dev-runtime-hydration-path-raced",
                    &self.runtime_root,
                    "runtime became nonempty before Shopify theme pull",
                ));
            }
            Some(Err(error)) => {
                return Err(hydration_path_error(
                    "dev-runtime-hydration-path-unsafe",
                    &self.runtime_root,
                    format!("inspect runtime entry before Shopify theme pull: {error}"),
                ));
            }
        }
        self.verify().map_err(|reason| {
            hydration_path_error(
                "dev-runtime-hydration-path-raced",
                &self.runtime_root,
                format!("runtime changed while proving it empty: {reason}"),
            )
        })
    }
}

pub(super) fn create_hydration_root(
    project_root: &Path,
    runtime_root: &Path,
) -> Result<HydrationRootProof, DevError> {
    let relative = runtime_root.strip_prefix(project_root).map_err(|_| {
        hydration_path_error(
            "dev-runtime-hydration-path-unsafe",
            runtime_root,
            format!(
                "runtime must remain below project root {}",
                project_root.display()
            ),
        )
    })?;
    let components = relative.components().collect::<Vec<_>>();
    if components.is_empty()
        || components
            .iter()
            .any(|component| !matches!(component, Component::Normal(_)))
    {
        return Err(hydration_path_error(
            "dev-runtime-hydration-path-unsafe",
            runtime_root,
            "runtime must be a strict normalized descendant of the project root",
        ));
    }

    let ambient_root = fs::symlink_metadata(project_root)
        .map(Metadata::from_just_metadata)
        .map_err(|error| {
            hydration_path_error(
                "dev-runtime-hydration-path-unsafe",
                runtime_root,
                format!("inspect project root: {error}"),
            )
        })?;
    let root_identity = DirectoryIdentity::capture(&ambient_root).map_err(|reason| {
        hydration_path_error(
            "dev-runtime-hydration-path-unsafe",
            runtime_root,
            format!("project root: {reason}"),
        )
    })?;
    let root = Dir::open_ambient_dir(project_root, ambient_authority()).map_err(|error| {
        hydration_path_error(
            "dev-runtime-hydration-path-unsafe",
            runtime_root,
            format!("open project root capability: {error}"),
        )
    })?;
    let opened_root = root.dir_metadata().map_err(|error| {
        hydration_path_error(
            "dev-runtime-hydration-path-unsafe",
            runtime_root,
            format!("inspect project root capability: {error}"),
        )
    })?;
    root_identity.verify(&opened_root).map_err(|reason| {
        hydration_path_error(
            "dev-runtime-hydration-path-raced",
            runtime_root,
            format!("project root changed while opening capability: {reason}"),
        )
    })?;

    let mut directory = root.try_clone().map_err(|error| {
        hydration_path_error(
            "dev-runtime-hydration-path-unsafe",
            runtime_root,
            format!("clone project root capability: {error}"),
        )
    })?;
    let mut traversed = PathBuf::new();
    let mut chain = Vec::with_capacity(components.len());
    for (index, component) in components.iter().enumerate() {
        let Component::Normal(name) = component else {
            unreachable!("components were normalized above")
        };
        let final_component = index + 1 == components.len();
        traversed.push(name);
        let absolute = project_root.join(&traversed);
        let (metadata, created) = match directory.symlink_metadata(name) {
            Ok(_) if final_component => {
                return Err(hydration_path_error(
                    "dev-runtime-hydration-path-raced",
                    runtime_root,
                    format!(
                        "initially missing runtime became occupied at {}",
                        absolute.display()
                    ),
                ));
            }
            Ok(metadata) => (metadata, false),
            Err(error) if error.kind() == io::ErrorKind::NotFound => {
                let mut builder = DirBuilder::new();
                builder.mode(0o755);
                match directory.create_dir_with(name, &builder) {
                    Ok(()) => {}
                    Err(error) if error.kind() == io::ErrorKind::AlreadyExists => {
                        return Err(hydration_path_error(
                            "dev-runtime-hydration-path-raced",
                            runtime_root,
                            format!(
                                "initially missing runtime path became occupied while creating {}",
                                absolute.display()
                            ),
                        ));
                    }
                    Err(error) => {
                        return Err(hydration_path_error(
                            "dev-runtime-hydration-path-unsafe",
                            runtime_root,
                            format!("create runtime directory {}: {error}", absolute.display()),
                        ));
                    }
                }
                let created = directory.symlink_metadata(name).map_err(|error| {
                    hydration_path_error(
                        "dev-runtime-hydration-path-unsafe",
                        runtime_root,
                        format!(
                            "inspect created runtime directory {}: {error}",
                            absolute.display()
                        ),
                    )
                })?;
                (created, true)
            }
            Err(error) => {
                return Err(hydration_path_error(
                    "dev-runtime-hydration-path-unsafe",
                    runtime_root,
                    format!("inspect runtime directory {}: {error}", absolute.display()),
                ));
            }
        };
        let initial_identity = DirectoryIdentity::capture(&metadata).map_err(|reason| {
            hydration_path_error(
                "dev-runtime-hydration-path-unsafe",
                runtime_root,
                format!("runtime directory {}: {reason}", absolute.display()),
            )
        })?;
        if created {
            directory
                .set_permissions(name, Permissions::from_mode(0o755))
                .map_err(|error| {
                    hydration_path_error(
                        "dev-runtime-hydration-path-unsafe",
                        runtime_root,
                        format!("set runtime directory mode {}: {error}", absolute.display()),
                    )
                })?;
        }
        let current = directory.symlink_metadata(name).map_err(|error| {
            hydration_path_error(
                "dev-runtime-hydration-path-unsafe",
                runtime_root,
                format!(
                    "reinspect runtime directory {}: {error}",
                    absolute.display()
                ),
            )
        })?;
        initial_identity.verify_object(&current).map_err(|reason| {
            hydration_path_error(
                "dev-runtime-hydration-path-raced",
                runtime_root,
                format!("runtime directory {} changed: {reason}", absolute.display()),
            )
        })?;
        let identity = DirectoryIdentity::capture(&current).map_err(|reason| {
            hydration_path_error(
                "dev-runtime-hydration-path-unsafe",
                runtime_root,
                format!("runtime directory {}: {reason}", absolute.display()),
            )
        })?;
        if created && current.mode() & 0o7777 != 0o755 {
            return Err(hydration_path_error(
                "dev-runtime-hydration-path-unsafe",
                runtime_root,
                format!(
                    "created runtime directory {} mode is not 0755",
                    absolute.display()
                ),
            ));
        }
        let child = directory.open_dir(name).map_err(|error| {
            hydration_path_error(
                "dev-runtime-hydration-path-unsafe",
                runtime_root,
                format!("open runtime directory {}: {error}", absolute.display()),
            )
        })?;
        let opened = child.dir_metadata().map_err(|error| {
            hydration_path_error(
                "dev-runtime-hydration-path-unsafe",
                runtime_root,
                format!(
                    "inspect runtime directory handle {}: {error}",
                    absolute.display()
                ),
            )
        })?;
        identity.verify(&opened).map_err(|reason| {
            hydration_path_error(
                "dev-runtime-hydration-path-raced",
                runtime_root,
                format!(
                    "runtime directory {} changed while opening: {reason}",
                    absolute.display()
                ),
            )
        })?;
        chain.push((traversed.clone(), identity));
        directory = child;
    }

    let runtime_identity = chain
        .last()
        .map(|(_, identity)| *identity)
        .expect("strict runtime descendant has a final identity");
    let proof = HydrationRootProof {
        project_root: project_root.to_path_buf(),
        root,
        root_identity,
        chain,
        runtime_root: runtime_root.to_path_buf(),
        runtime: directory,
        runtime_identity,
    };
    proof.verify().map_err(|reason| {
        hydration_path_error(
            "dev-runtime-hydration-path-raced",
            runtime_root,
            format!("runtime changed after creation: {reason}"),
        )
    })?;
    Ok(proof)
}

pub(super) fn validate_hydrated_runtime(proof: &HydrationRootProof) -> Result<(), DevError> {
    proof.verify().map_err(|reason| {
        retained_runtime_error(
            "dev-runtime-hydration-invalid",
            &proof.runtime_root,
            format!("Shopify theme pull replaced or invalidated the selected runtime: {reason}"),
        )
    })?;
    let hydrated = contains_regular_file(&proof.runtime).map_err(|error| {
        retained_runtime_error(
            "dev-runtime-hydration-invalid",
            &proof.runtime_root,
            format!("inspect Shopify theme pull output: {error}"),
        )
    })?;
    proof.verify().map_err(|reason| {
        retained_runtime_error(
            "dev-runtime-hydration-invalid",
            &proof.runtime_root,
            format!("Shopify theme pull output changed during validation: {reason}"),
        )
    })?;
    if !hydrated {
        return Err(retained_runtime_error(
            "dev-runtime-hydration-invalid",
            &proof.runtime_root,
            "Shopify theme pull completed without materializing a regular theme file",
        ));
    }
    Ok(())
}

fn contains_regular_file(root: &Dir) -> io::Result<bool> {
    let mut pending = vec![root.try_clone()?];
    while let Some(directory) = pending.pop() {
        for entry in directory.entries()? {
            let entry = entry?;
            let file_type = entry.file_type()?;
            if file_type.is_file() {
                let opened = directory.open(entry.file_name())?;
                if opened.metadata()?.is_file() {
                    return Ok(true);
                }
            } else if file_type.is_dir() {
                pending.push(directory.open_dir(entry.file_name())?);
            }
        }
    }
    Ok(false)
}

fn hydration_path_error(category: &str, runtime_root: &Path, context: impl AsRef<str>) -> DevError {
    retained_runtime_error(category, runtime_root, context)
}

pub(super) fn retained_runtime_error(
    category: &str,
    runtime_root: &Path,
    context: impl AsRef<str>,
) -> DevError {
    DevError::new(
        category,
        format!(
            "{}; partial local state at {} was retained; manually clean that runtime and retry",
            context.as_ref(),
            runtime_root.display()
        ),
    )
}
