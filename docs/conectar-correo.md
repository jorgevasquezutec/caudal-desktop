# Conectar tu correo a Caudal

Caudal lee los avisos que te manda tu banco para registrar tus movimientos. No hay un servidor de Caudal en medio: la app
habla directamente con Gmail u Outlook desde tu computadora. Por eso necesitas crear tu propia **credencial**, que es
como un carné con el que tu copia de Caudal se identifica ante Google o Microsoft.

Se hace una sola vez. Sigue solo la parte de tu correo:

- [Gmail](#gmail)
- [Outlook, Hotmail o Microsoft 365](#outlook-hotmail-o-microsoft-365)

> Las páginas de Google y Microsoft pueden aparecer en español o en inglés según tu cuenta. Aquí van los nombres en inglés,
> que son los de la documentación oficial. Pasos revisados en diciembre de 2026.

---

## Gmail

Hay dos formas. Elige una:

| | A. Modo Personal (recomendado) | B. Modo Externo |
|---|---|---|
| Para quién | Vas a conectar **una** cuenta de Gmail | Vas a conectar **varias** cuentas de Gmail |
| Pasos | Menos | Más |
| Aviso de "app no verificada" | No aparece | Aparece |
| Caducidad | Sin el límite de 7 días | 7 días, hasta que publiques la app (paso B.4) |

Caudal guarda una sola credencial de Google. El modo Personal solo funciona con la cuenta que lo creó y después no se puede
cambiar a Externo, así que con dos Gmail necesitas la opción B.

### Opción A: modo Personal

1. Entra a Google **con la misma cuenta de Gmail que quieres conectar** y abre la
   [página de inicio del modo Personal](https://console.cloud.google.com/auth/overview/personal).
2. Deja que cree un proyecto nuevo o elige uno que ya sea Personal.
3. En **Application type** elige **Desktop app** (aplicación de escritorio).
4. Acepta los términos y pulsa **Continue**.
5. Aparecen tu **Client ID** y tu **Client secret**. Cópialos o pulsa **Download JSON**. **El secreto no se vuelve a
   mostrar** al cerrar esa ventana.
6. Falta dar acceso a Gmail: abre la [página de la API de Gmail](https://console.cloud.google.com/apis/library/gmail.googleapis.com),
   comprueba arriba que esté elegido el mismo proyecto y pulsa **Enable** (habilitar).

Sigue en [Pegar los datos en Caudal](#pegar-los-datos-en-caudal).

### Opción B: modo Externo

**B.1. Proyecto y API**

1. Abre la [consola de Google Cloud](https://console.cloud.google.com/) y crea un proyecto, por ejemplo "Mi Caudal".
2. Con ese proyecto elegido arriba, abre la [página de la API de Gmail](https://console.cloud.google.com/apis/library/gmail.googleapis.com)
   y pulsa **Enable**.

**B.2. Pantalla de consentimiento** (lo que verás cuando Google te pida permiso)

1. En el menú, entra a **Google Auth platform > Branding** y pulsa **Get Started**.
2. Escribe un nombre para la app y tu correo de soporte. Pulsa **Next**.
3. En **Audience** elige **External**. Pulsa **Next**.
4. Escribe tu correo de contacto y pulsa **Next**. Acepta la política, y pulsa **Continue** y **Create**.
5. Entra a **Audience**. En **Test users** pulsa **Add users**, escribe cada dirección de Gmail que vas a conectar y pulsa
   **Save**.

**B.3. Credencial**

1. Entra a **Google Auth platform > Clients** y pulsa **Create Client**.
2. En **Application type** elige **Desktop app**, ponle un nombre y pulsa **Create**.
3. Copia el **Client ID** y el **Client secret**. **El secreto solo se muestra en este momento.**

**B.4. Evitar que caduque cada 7 días**

Recién creada, la app queda en estado **Testing** (prueba). Así, Google anula el permiso **a los 7 días** y tendrías que
reconectar tu correo cada semana. Para evitarlo:

1. Entra a **Google Auth platform > Audience**.
2. Pulsa **Publish app** y confirma. El estado pasa a **In production**.
3. Si ya habías conectado el correo en Caudal, vuelve a conectarlo: el permiso anterior conserva su límite de 7 días.

Publicar no hace públicos tus correos. Significa que otras cuentas de Google también podrían usar tu credencial, así que no
la compartas. No hace falta pedir la verificación de Google para tu propio uso.

Al conectar verás un aviso de que Google no verificó la app. Es normal, porque la app es tuya: abre las opciones avanzadas
del aviso y continúa. Hazlo solo si acabas de pulsar Conectar en Caudal y reconoces el nombre que le pusiste.

---

## Outlook, Hotmail o Microsoft 365

Microsoft pide una cuenta de Azure con una suscripción activa, aunque tu correo sea personal. En la
[guía de registro](https://learn.microsoft.com/es-es/entra/identity-platform/quickstart-register-app) está el enlace para
crear una gratuita.

**1. Registrar la app**

1. Abre el [centro de administración de Microsoft Entra](https://entra.microsoft.com/).
2. Entra a **Entra ID > App registrations** y pulsa **New registration**.
3. Escribe un nombre, por ejemplo "Mi Caudal".
4. En **Supported account types** elige **Any Entra ID Tenant + Personal Microsoft accounts**. Elige esta aunque tu correo
   sea personal: es la que Caudal necesita.
5. Pulsa **Register**.
6. En la página **Overview**, copia el **Application (client) ID**.

**2. Indicar que es una app de escritorio**

1. En el menú de tu app, entra a **Manage > Authentication** y pulsa **Add Redirect URI**.
2. Elige **Mobile and desktop applications**. No elijas **Web**: Caudal no podría conectarse.
3. En la dirección personalizada escribe exactamente esto, sin nada más, y pulsa **Configure**:

   ```
   http://localhost
   ```

4. En esa misma sección busca **Allow public client flows**, ponlo en **Yes** y pulsa **Save**.

**No crees ningún secreto**: Outlook no lo usa en apps de escritorio.

Si tu correo es del trabajo o de la universidad, puede que el administrador tenga que aprobar la app.

---

## Pegar los datos en Caudal

1. Abre Caudal y entra a **Ajustes**.
2. Pega los datos en la tarjeta de tu proveedor y guarda:
   - **Credencial de Google, para Gmail:** el ID de cliente (**Client ID**) y el secreto (**Client secret**).
   - **Credencial de Microsoft, para Outlook:** solo el ID de aplicación (**Application (client) ID**).
3. Entra a **Conexiones** y pulsa conectar Gmail o conectar Outlook. Se abre tu navegador.
4. Elige tu cuenta y acepta el permiso para leer el correo.
5. Cuando la página diga que ya puedes cerrar la pestaña, vuelve a Caudal. Tienes 5 minutos para completar este paso.

## Qué puede hacer Caudal con tu correo

- Solo pide permiso de **lectura**: no puede enviar, borrar ni modificar correos.
- El permiso y el secreto se guardan en el llavero de tu sistema, no en un archivo a la vista.
- Un correo que se hace pasar por tu banco no se registra solo: Caudal mira si Gmail u Outlook pudieron comprobar al remitente
  y, si no, lo deja aparte con un aviso.
- Puedes retirar el permiso cuando quieras desde tu [cuenta de Google](https://myaccount.google.com/connections) o tu
  [cuenta de Microsoft](https://account.live.com/consent/Manage). Con un correo de trabajo o estudios, consulta a tu
  administrador.

## Si algo falla

| Qué ves | Qué hacer |
|---|---|
| Caudal pide volver a conectar **cada semana** | La app de Google sigue en **Testing**. Haz el paso B.4. |
| Caudal pide volver a conectar **de vez en cuando** | Es normal si cambiaste tu contraseña, retiraste el permiso o pasaste meses sin usarlo. Conecta otra vez. |
| "La API de Gmail no está activada" | Habilita la API en el **mismo** proyecto donde creaste la credencial. |
| Google muestra `client_user_mismatch` | Usaste el modo Personal con otra cuenta. Entra con la que creó la credencial o usa la opción B. |
| Google dice que no tienes acceso a la app | Falta tu dirección en **Test users** (paso B.2). |
| Microsoft muestra `AADSTS50011` | La dirección no es exactamente `http://localhost`, o quedó en otra plataforma. |
| "Azure trata tu app como web" | Registraste la dirección en **Web**. Bórrala y agrégala en **Mobile and desktop applications**. |
| "La credencial no es válida" | Copia de nuevo el ID y el secreto. Si perdiste el secreto de Google, agrega uno nuevo en **Clients** con **Add Secret**. |
| Todo funcionaba y dejó de hacerlo tras meses sin usar Caudal | Google borra las credenciales sin uso durante seis meses y avisa por correo 30 días antes. Se pueden recuperar durante 30 días. |

## Documentación oficial

**Google**
- [Primeros pasos y modo Personal](https://support.google.com/cloud/answer/15544987?hl=es)
- [Audiencia, usuarios de prueba y límite de 7 días](https://support.google.com/cloud/answer/15549945?hl=es)
- [Configurar la pantalla de consentimiento](https://developers.google.com/workspace/guides/configure-oauth-consent?hl=es-419)
- [Crear credenciales de escritorio](https://developers.google.com/workspace/guides/create-credentials?hl=es-419)
- [Habilitar una API](https://developers.google.com/workspace/guides/enable-apis?hl=es-419)
- [Administrar clientes y secretos](https://support.google.com/cloud/answer/15549257?hl=es)
- [Apps no verificadas](https://support.google.com/cloud/answer/7454865?hl=es)

**Microsoft**
- [Registrar una aplicación](https://learn.microsoft.com/es-es/entra/identity-platform/quickstart-register-app)
- [Agregar una dirección de redirección](https://learn.microsoft.com/es-es/entra/identity-platform/how-to-add-redirect-uri)
- [Registro de apps de escritorio](https://learn.microsoft.com/es-es/entra/identity-platform/scenario-desktop-app-registration)
- [Reglas de la dirección `http://localhost`](https://learn.microsoft.com/es-es/entra/identity-platform/reply-url)
