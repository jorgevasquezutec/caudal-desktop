//! Tipo de cambio SUNAT, desde apis.net.pe (la misma fuente que el original).
//!
//! Aquí solo está la consulta de UNA fecha. La política la pone quien llama; el original (`lib/exchangeRate.ts`) hacía:
//! 1. Los movimientos en soles no llevan tipo de cambio.
//! 2. Para dólares, la fecha es el día de Lima del movimiento. Primero busca en `exchange_rates` la más reciente
//!    entre esa fecha y siete días antes (SUNAT no publica en fines de semana ni feriados); solo si no hay, consulta.
//! 3. Guarda lo consultado con la fecha que devuelve el servicio, sin pisar una fila que ya exista.
//! 4. Si no hay dato para esa fecha: en un movimiento manual usa el de hoy; en los que vienen de correos, estados de
//!    cuenta o recurrentes lo deja vacío, porque usar el de hoy falsearía lo que costó en soles.
//! 5. En lote consulta una vez por día distinto, no por movimiento.
//! 6. Convierte siempre con la venta (`sell`), y un fallo aquí nunca impide guardar el movimiento.
//!
//! El servicio gratuito limita a cerca de una consulta cada dos o tres segundos (429); por eso importa la caché.

use crate::{http, Error, Result, Retry};
use caudal_core::dates::parse_date;
use caudal_core::money::FxRate;
use chrono::NaiveDate;
use serde::Deserialize;
use std::fmt;
use std::time::Duration;
use url::Url;

/// Texto de `exchange_rates.source` para estas tasas.
pub const SOURCE: &str = "sunat";

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct SunatRate {
    pub date: NaiveDate,
    /// Compra.
    pub buy: FxRate,
    /// Venta: la que se usa para pasar dólares a soles.
    pub sell: FxRate,
}

#[derive(Clone)]
pub struct Sunat {
    pub url: Url,
    /// Opcional: con un token de apis.net.pe el límite de consultas es mayor.
    pub token: Option<String>,
    /// Tope de cada intento: es un servicio de terceros y no debe trabar el registro de un movimiento.
    pub timeout: Duration,
    pub retry: Retry,
}

impl Default for Sunat {
    fn default() -> Self {
        Self {
            url: Url::parse("https://api.apis.net.pe/v1/tipo-cambio-sunat").expect("dirección fija válida"),
            token: None,
            timeout: Duration::from_secs(4),
            retry: Retry { attempts: 3, max_wait: Duration::from_secs(4), ..Retry::default() },
        }
    }
}

impl fmt::Debug for Sunat {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        f.debug_struct("Sunat").field("url", &self.url.as_str()).finish_non_exhaustive()
    }
}

impl Sunat {
    /// Tasa de esa fecha. `None` si SUNAT no tiene dato (una fecha futura, por ejemplo).
    pub async fn rate(&self, date: NaiveDate) -> Result<Option<SunatRate>> {
        #[derive(Deserialize)]
        struct Response {
            compra: FxRate,
            venta: FxRate,
            fecha: Option<String>,
        }
        const ACTION: &str = "consultar el tipo de cambio";

        let mut url = self.url.clone();
        url.query_pairs_mut().append_pair("fecha", &date.to_string());
        let mut request = http::client(self.timeout)?.get(url);
        if let Some(token) = &self.token {
            request = request.bearer_auth(token);
        }
        let reply = http::send(request, self.retry).await?;
        match reply.status.as_u16() {
            200 => {}
            404 => return Ok(None),
            429 => return Err(Error::Busy),
            status => return Err(Error::Server { action: ACTION, status }),
        }
        let Response { compra: buy, venta: sell, fecha } = reply.json(ACTION)?;
        if buy.0 <= 0 || sell.0 <= 0 {
            return Err(Error::BadResponse(ACTION));
        }
        Ok(Some(SunatRate { date: fecha.as_deref().and_then(parse_date).unwrap_or(date), buy, sell }))
    }
}
