//! A `Bros` implementer that supplies none of the seven methods added after
//! 0.2.2 must still compile (BROS-4 finding 8), and the defaults must behave.

use std::sync::Mutex;

use anyhow::Result;
use bros::{Bros, BrosError, BrosPath, BrosProcess, LineStream, StatResult, StrOrBrosPath};

struct Minimal {
    written: Mutex<Vec<String>>,
}

#[async_trait::async_trait]
impl Bros for Minimal {
    fn name(&self) -> &str {
        "minimal"
    }
    fn normpath(&self, path: &StrOrBrosPath<'_>) -> BrosPath {
        bros::normalize_path_arg(path)
    }
    fn home(&self) -> BrosPath {
        BrosPath::new("/")
    }
    fn cwd(&self) -> BrosPath {
        BrosPath::new("/")
    }
    async fn chdir(&self, _: &BrosPath) -> Result<()> {
        Ok(())
    }
    async fn stat(&self, _: &BrosPath, _: bool) -> Result<StatResult> {
        unimplemented!()
    }
    async fn iterdir(&self, _: &BrosPath) -> Result<Vec<BrosPath>> {
        Ok(vec![])
    }
    async fn glob(&self, _: &BrosPath, _: &str, _: bool) -> Result<Vec<BrosPath>> {
        Ok(vec![])
    }
    async fn read_bytes(&self, path: &BrosPath, limit: Option<usize>) -> Result<Vec<u8>> {
        if path.to_string_lossy().ends_with("missing") {
            anyhow::bail!("no such file");
        }
        let data = vec![7u8; 50];
        Ok(match limit {
            Some(n) => data[..n.min(data.len())].to_vec(),
            None => data,
        })
    }
    async fn read_text(&self, path: &BrosPath) -> Result<String> {
        if path.to_string_lossy().ends_with("missing") {
            anyhow::bail!("no such file");
        }
        Ok("text".into())
    }
    async fn read_lines(&self, _: &BrosPath) -> Result<Vec<String>> {
        Ok(vec![])
    }
    async fn read_lines_stream(&self, _: &BrosPath) -> Result<LineStream> {
        unimplemented!()
    }
    async fn write_bytes(&self, _: &BrosPath, d: &[u8]) -> Result<usize> {
        Ok(d.len())
    }
    async fn write_text(&self, path: &BrosPath, d: &str, _: bool) -> Result<usize> {
        self.written
            .lock()
            .unwrap()
            .push(path.to_string_lossy().to_string());
        Ok(d.len())
    }
    async fn mkdir(&self, _: &BrosPath, _: bool, _: bool) -> Result<()> {
        Ok(())
    }
    async fn exec(&self, _: &[String]) -> Result<Box<dyn BrosProcess>> {
        unimplemented!()
    }
}

fn minimal() -> Minimal {
    Minimal {
        written: Mutex::new(vec![]),
    }
}

#[tokio::test]
async fn batch_defaults_loop_over_single_calls() {
    let m = minimal();
    let (a, b) = (BrosPath::new("a"), BrosPath::new("b"));
    let w = m.batch_write(&[(&a, "xx"), (&b, "yyy")]).await.unwrap();
    assert_eq!(*w[0].as_ref().unwrap(), 2);
    assert_eq!(*w[1].as_ref().unwrap(), 3);
    assert_eq!(*m.written.lock().unwrap(), vec!["a", "b"]);

    let missing = BrosPath::new("missing");
    let r = m.batch_read_text(&[&a, &missing]).await.unwrap();
    assert_eq!(r[0].as_ref().unwrap(), "text");
    assert!(r[1].is_err());
}

#[tokio::test]
async fn read_bytes_safe_default_goes_through_read_bytes() {
    let m = minimal();
    let p = BrosPath::new("f");
    assert_eq!(m.read_bytes_safe(&p, Some(50)).await.unwrap().len(), 50);
    assert_eq!(m.read_bytes_safe(&p, None).await.unwrap().len(), 50);
    let err = m.read_bytes_safe(&p, Some(10)).await.unwrap_err();
    match err.downcast_ref::<BrosError>() {
        Some(BrosError::FileTooLarge { limit, size, .. }) => {
            assert_eq!(*limit, 10);
            assert!(*size > 10);
        }
        other => panic!("expected FileTooLarge, got {other:?}"),
    }
    // usize::MAX must not overflow.
    assert_eq!(
        m.read_bytes_safe(&p, Some(usize::MAX)).await.unwrap().len(),
        50
    );
}

#[tokio::test]
async fn mutating_defaults_refuse_instead_of_degrading() {
    let m = minimal();
    let p = BrosPath::new("f");
    let errs = [
        m.remove(&p, false).await.unwrap_err(),
        m.rename(&p, &p).await.unwrap_err(),
        m.write_atomic_text(&p, "x").await.unwrap_err(),
        m.write_atomic_bytes(&p, b"x").await.unwrap_err(),
    ];
    for e in errs {
        assert!(
            matches!(
                e.downcast_ref::<BrosError>(),
                Some(BrosError::Unsupported { .. })
            ),
            "{e:?}"
        );
        assert!(
            e.to_string().contains("not supported by this backend"),
            "{e}"
        );
    }
    // Nothing was silently written non-atomically.
    assert!(m.written.lock().unwrap().is_empty());
}
