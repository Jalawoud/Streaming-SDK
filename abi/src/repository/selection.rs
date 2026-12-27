//! Resolve client requests from a single verified snapshot.
use super::*;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Signed {
    directory: PathBuf,
    publisher_key: PathBuf,
}

#[derive(Deserialize)]
#[serde(rename_all = "snake_case")]
enum Filter {
    Grayscale,
    Signed(Signed),
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Request {
    #[serde(default)]
    managed: bool,
    pad: Option<Signed>,
    filter: Option<Filter>,
    #[serde(default)]
    flags: Vec<String>,
    #[serde(default)]
    allow_pad: bool,
}

fn project(s: sdk::Selected, active: Vec<sdk::ActivePlugin>) -> Result<Vec<u8>> {
    let filter = s.filter.map(|f| match f {
        sdk::Filter::Grayscale => object!({"kind":"grayscale"}),
        sdk::Filter::Signed(id, table) => object!({"kind":"signed","id":id,
            "eight": &table.video_table(false)[..256],"ten": &table.video_table(true)[..]}),
    });
    let pad = s.pad.map(|(id, map)| {
        let destinations = [0, 1, 2, 3].map(|i| map.apply(1 << (12 + i)).trailing_zeros() - 12);
        object!({"id":id,"destinations":destinations})
    });
    json(object!({"active":active,"filter":filter,"pad":pad}))
}

pub(super) fn resolve(manager: &Manager, input: &[u8]) -> Result<Vec<u8>> {
    let req: Request = parse(input)?;
    let pad = req.pad.map(|p| sdk::SignedFaceMap {
        directory: p.directory,
        publisher_key: p.publisher_key,
    });
    let filter = req.filter.map(|f| match f {
        Filter::Grayscale => sdk::PostProcess::Grayscale,
        Filter::Signed(s) => sdk::PostProcess::Signed {
            directory: s.directory,
            publisher_key: s.publisher_key,
        },
    });
    let mut selection = backend(sdk::Selection::for_request(
        req.managed,
        pad.as_ref(),
        filter.as_ref(),
    ))?;
    for flag in &req.flags {
        if !backend(selection.accept(flag))? {
            return Err(Error::invalid("unrecognized plugin selection option"));
        }
    }
    let (selected, active) = backend(selection.resolve(manager, req.allow_pad))?;
    project(selected, active)
}

// The selection parser also supports a host CLI interleaving non-plugin arguments.
pub(super) fn accept(input: &[u8]) -> Result<Vec<u8>> {
    let flags: Vec<String> = parse(input)?;
    let mut selection = sdk::Selection::default();
    let accepted = flags
        .iter()
        .map(|flag| backend(selection.accept(flag)))
        .collect::<Result<Vec<_>>>()?;
    json(accepted)
}
