use serde::ser::SerializeStruct;
use serde::{Serialize, Serializer};

/// Every command returns this. Serialized as `{ kind, message }`.
#[derive(Debug, thiserror::Error)]
#[error("{}", self.text())]
pub enum AppError {
    Io(String),
    InvalidPath(String),
    InvalidArgument(String),
    Spawn { program: String, message: String },
    Timeout(String),
    NotGitRepo,
    Git(String),
    SdkNotFound,
    Setting(String),
    SdkToolMissing(String),
    Download(String),
    Adb(String),
    Wireless(String),
    Mirror(String),
    Screens(String),
    Network(String),
    Emulator(String),
    GradlewNotFound,
    Gradle(String),
    TaskAlreadyRunning,
    Cancelled,
    ChatCliNotFound(String),
}

impl AppError {
    fn text(&self) -> String {
        match self {
            Self::Io(e) => trf!("Ошибка ввода-вывода: {e}", "Input/output error: {e}"),
            Self::InvalidPath(path) => trf!(
                "Путь не существует или недоступен: {path}",
                "The path does not exist or cannot be accessed: {path}"
            ),
            Self::InvalidArgument(what) => {
                trf!("Некорректный аргумент: {what}", "Invalid argument: {what}")
            }
            Self::Spawn { program, message } => trf!(
                "Не удалось запустить «{program}»: {message}",
                "Could not start “{program}”: {message}"
            ),
            Self::Timeout(what) => trf!("Превышено время ожидания: {what}", "Timed out: {what}"),
            Self::NotGitRepo => tr!(
                "Папка не является git-репозиторием",
                "The folder is not a git repository"
            )
            .into(),
            Self::Git(e) => format!("git: {e}"),
            Self::SdkNotFound => tr!(
                "Android SDK не найден. Укажите его папку в настройках (шестерёнка вверху) \
                 либо установите SDK через Android Studio",
                "Android SDK not found. Set its folder in the settings (the gear icon at the \
                 top) or install the SDK with Android Studio"
            )
            .into(),
            Self::Setting(e) => trf!(
                "Неверный путь в настройках: {e}",
                "Wrong path in the settings: {e}"
            ),
            Self::SdkToolMissing(tool) => trf!(
                "В Android SDK нет «{tool}». Установите компонент через SDK Manager",
                "The Android SDK has no “{tool}”. Install it with the SDK Manager"
            ),
            Self::Download(e) => trf!("Не удалось скачать: {e}", "Could not download: {e}"),
            Self::Adb(e) => format!("adb: {e}"),
            Self::Wireless(e) => format!("Wi‑Fi: {e}"),
            Self::Mirror(e) => trf!("Экран устройства: {e}", "Device screen: {e}"),
            Self::Screens(e) => trf!("Экраны: {e}", "Screens: {e}"),
            Self::Network(e) => trf!("Инспектор сети: {e}", "Network inspector: {e}"),
            Self::Emulator(e) => trf!("Эмулятор: {e}", "Emulator: {e}"),
            Self::GradlewNotFound => tr!(
                "В проекте нет gradlew — это не Gradle-проект или wrapper не закоммичен",
                "The project has no gradlew: it is not a Gradle project, or the wrapper \
                 is not committed"
            )
            .into(),
            Self::Gradle(e) => e.clone(),
            Self::TaskAlreadyRunning => tr!(
                "Уже выполняется другая задача",
                "Another task is already running"
            )
            .into(),
            Self::Cancelled => tr!("Отменено", "Cancelled").into(),
            Self::ChatCliNotFound(program) => trf!(
                "Программа чата «{program}» не найдена. Укажите её имя или полный путь \
                 в истории чатов (шестерёнка)",
                "The chat program “{program}” was not found. Set its name or full path \
                 in the chat history (the gear icon)"
            ),
        }
    }

    pub fn kind(&self) -> &'static str {
        match self {
            AppError::Io(_) => "io",
            AppError::InvalidPath(_) => "invalidPath",
            AppError::InvalidArgument(_) => "invalidArgument",
            AppError::Spawn { .. } => "spawn",
            AppError::Timeout(_) => "timeout",
            AppError::NotGitRepo => "notGitRepo",
            AppError::Git(_) => "git",
            AppError::SdkNotFound => "sdkNotFound",
            AppError::Setting(_) => "setting",
            AppError::SdkToolMissing(_) => "sdkToolMissing",
            AppError::Download(_) => "download",
            AppError::Adb(_) => "adb",
            AppError::Network(_) => "network",
            AppError::Screens(_) => "screens",
            AppError::Mirror(_) => "mirror",
            AppError::Wireless(_) => "wireless",
            AppError::Emulator(_) => "emulator",
            AppError::GradlewNotFound => "gradlewNotFound",
            AppError::Gradle(_) => "gradle",
            AppError::TaskAlreadyRunning => "taskAlreadyRunning",
            AppError::Cancelled => "cancelled",
            AppError::ChatCliNotFound(_) => "chatCliNotFound",
        }
    }
}

impl Serialize for AppError {
    fn serialize<S: Serializer>(&self, serializer: S) -> Result<S::Ok, S::Error> {
        let mut s = serializer.serialize_struct("AppError", 2)?;
        s.serialize_field("kind", self.kind())?;
        s.serialize_field("message", &self.to_string())?;
        s.end()
    }
}

impl From<std::io::Error> for AppError {
    fn from(e: std::io::Error) -> Self {
        AppError::Io(e.to_string())
    }
}

pub type AppResult<T> = Result<T, AppError>;
