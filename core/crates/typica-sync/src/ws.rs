use crate::client::SyncHttpClient;
use crate::error::SyncError;
use tokio::net::TcpStream;
use tokio_tungstenite::tungstenite::client::IntoClientRequest;
use tokio_tungstenite::tungstenite::http::header::{AUTHORIZATION, HeaderValue};
use tokio_tungstenite::{MaybeTlsStream, WebSocketStream, connect_async};

pub async fn connect_sync_ws(
    client: &SyncHttpClient,
) -> Result<WebSocketStream<MaybeTlsStream<TcpStream>>, SyncError> {
    let url = client.ws_url()?;
    let mut request = url.as_str().into_client_request()?;
    if let Some(token) = client.bearer_token() {
        let header_val = HeaderValue::from_str(&format!("Bearer {token}"))
            .map_err(|e| SyncError::InvalidResponse(format!("invalid bearer token header: {e}")))?;
        request.headers_mut().insert(AUTHORIZATION, header_val);
    }
    let (stream, _) = connect_async(request).await?;
    Ok(stream)
}
