//! Variable names a secret may never take (decision 0071): names that load code, redirect lookups, or swap a
//! provider's endpoint. The vault refuses them when a secret is set, linked or requested, and the agents domain again at
//! launch. Names compare without case, as Windows does.
//!
//! The refused names fall in two classes, kept here only (decision 0174, amendment A5): the endpoint class, an explicit
//! list of the built-in kinds' model-API base URLs and the proxy names, which only changes where traffic goes; and the
//! injection class, everything else, which loads code, redirects lookups or changes what is trusted. The vault refuses
//! both; a kind's standing launch settings accept the endpoint class.

/// The class of a variable name.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum EnvClass {
    /// Any name not listed here.
    Plain,
    /// A built-in kind's model-API base URL or a proxy, from an explicit list (`ANTHROPIC_BASE_URL`, `HTTP_PROXY`).
    Endpoint,
    /// A name that loads code, redirects lookups, changes a trust store or a provider's routing.
    Injection,
}

/// The endpoint class, exact names only. The list is explicit rather than every `*_BASE_URL` because some tools read a
/// `*_BASE_URL` as a download mirror (`PUPPETEER_DOWNLOAD_BASE_URL` fetches a binary that is then run), which loads code
/// rather than routing traffic. Only the model-API base URLs of the built-in kinds that the repository names are here;
/// none is named for Antigravity.
const ENDPOINT_NAMES: &[&str] = &[
    "ANTHROPIC_BASE_URL",
    "OPENAI_BASE_URL",
    "OPENAI_API_BASE",
    "HTTP_PROXY",
    "HTTPS_PROXY",
    "ALL_PROXY",
    "NO_PROXY",
];

/// Exact names of the injection class.
const INJECTION_NAMES: &[&str] = &[
    "PATH",
    "PATHEXT",
    "COMSPEC",
    "HOME",
    "USERPROFILE",
    "APPDATA",
    "LOCALAPPDATA",
    "TMP",
    "TEMP",
    "TMPDIR",
    "SHELL",
    "ENV",
    "BASH_ENV",
    "NODE_OPTIONS",
    "NODE_PATH",
    "RUBYOPT",
    "PERL5OPT",
    "JAVA_TOOL_OPTIONS",
    "_JAVA_OPTIONS",
    "CLASSPATH",
    "PERL5LIB",
    "RUBYLIB",
    "EDITOR",
    "VISUAL",
    "PAGER",
    "SYSTEMROOT",
    "WINDIR",
    // Trust stores: they let traffic be intercepted.
    "NODE_TLS_REJECT_UNAUTHORIZED",
    "NODE_EXTRA_CA_CERTS",
    "SSL_CERT_FILE",
    "SSL_CERT_DIR",
    "CURL_CA_BUNDLE",
    "REQUESTS_CA_BUNDLE",
    "OPENSSL_CONF",
    // Provider routing of the built-in kinds.
    "CLAUDE_CODE_USE_BEDROCK",
    "CLAUDE_CODE_USE_VERTEX",
    "CLAUDE_CODE_USE_FOUNDRY",
];

/// Suffixes of the injection class: every base URL outside [`ENDPOINT_NAMES`], refused as the vault always refused it.
const INJECTION_SUFFIXES: &[&str] = &["_BASE_URL"];

/// Prefixes of the injection class: the dynamic loader, Python, git, ssh, exported bash functions and npm settings.
const INJECTION_PREFIXES: &[&str] = &[
    "LD_",
    "DYLD_",
    "PYTHON",
    "GIT_",
    "SSH_",
    "BASH_FUNC_",
    "NPM_CONFIG_",
];

/// The class of `name`: an exact endpoint name, else injection by name, prefix or suffix, else plain.
#[must_use]
pub fn env_name_class(name: &str) -> EnvClass {
    let upper = name.to_ascii_uppercase();
    if ENDPOINT_NAMES.contains(&upper.as_str()) {
        EnvClass::Endpoint
    } else if INJECTION_NAMES.contains(&upper.as_str())
        || INJECTION_PREFIXES
            .iter()
            .any(|prefix| upper.starts_with(prefix))
        || INJECTION_SUFFIXES
            .iter()
            .any(|suffix| upper.ends_with(suffix))
    {
        EnvClass::Injection
    } else {
        EnvClass::Plain
    }
}

/// Whether a secret may not be named `name`: either class.
#[must_use]
pub fn is_dangerous_env_name(name: &str) -> bool {
    env_name_class(name) != EnvClass::Plain
}

#[cfg(test)]
mod tests {
    use super::{EnvClass, env_name_class, is_dangerous_env_name};

    /// The refused list as it stood before the split into classes (decision 0174, amendment A5), copied here so the
    /// split can never drop a name.
    const OLD_NAMES: &[&str] = &[
        "PATH",
        "PATHEXT",
        "COMSPEC",
        "HOME",
        "USERPROFILE",
        "APPDATA",
        "LOCALAPPDATA",
        "TMP",
        "TEMP",
        "TMPDIR",
        "SHELL",
        "ENV",
        "BASH_ENV",
        "NODE_OPTIONS",
        "NODE_PATH",
        "RUBYOPT",
        "PERL5OPT",
        "JAVA_TOOL_OPTIONS",
        "_JAVA_OPTIONS",
        "CLASSPATH",
        "PERL5LIB",
        "RUBYLIB",
        "EDITOR",
        "VISUAL",
        "PAGER",
        "SYSTEMROOT",
        "WINDIR",
        "HTTP_PROXY",
        "HTTPS_PROXY",
        "ALL_PROXY",
        "NO_PROXY",
        "NODE_TLS_REJECT_UNAUTHORIZED",
        "NODE_EXTRA_CA_CERTS",
        "SSL_CERT_FILE",
        "SSL_CERT_DIR",
        "CURL_CA_BUNDLE",
        "REQUESTS_CA_BUNDLE",
        "OPENSSL_CONF",
        "OPENAI_API_BASE",
        "CLAUDE_CODE_USE_BEDROCK",
        "CLAUDE_CODE_USE_VERTEX",
        "CLAUDE_CODE_USE_FOUNDRY",
    ];
    const OLD_PREFIXES: &[&str] = &[
        "LD_",
        "DYLD_",
        "PYTHON",
        "GIT_",
        "SSH_",
        "BASH_FUNC_",
        "NPM_CONFIG_",
    ];
    const OLD_SUFFIXES: &[&str] = &["_BASE_URL"];

    #[test]
    fn every_name_the_old_list_refused_is_still_refused() {
        for name in OLD_NAMES {
            assert!(is_dangerous_env_name(name), "{name}");
            assert!(is_dangerous_env_name(&name.to_ascii_lowercase()), "{name}");
        }
        for prefix in OLD_PREFIXES {
            assert!(is_dangerous_env_name(&format!("{prefix}X")), "{prefix}");
        }
        for suffix in OLD_SUFFIXES {
            assert!(is_dangerous_env_name(&format!("X{suffix}")), "{suffix}");
        }
    }

    #[test]
    fn endpoint_names_are_base_urls_and_proxies_and_everything_else_refused_is_injection() {
        for (name, class) in [
            ("ANTHROPIC_BASE_URL", EnvClass::Endpoint),
            ("openai_base_url", EnvClass::Endpoint),
            ("OPENAI_API_BASE", EnvClass::Endpoint),
            ("HTTP_PROXY", EnvClass::Endpoint),
            ("https_proxy", EnvClass::Endpoint),
            ("ALL_PROXY", EnvClass::Endpoint),
            ("NO_PROXY", EnvClass::Endpoint),
            ("LD_PRELOAD", EnvClass::Injection),
            ("DYLD_INSERT_LIBRARIES", EnvClass::Injection),
            ("NODE_OPTIONS", EnvClass::Injection),
            ("PATH", EnvClass::Injection),
            ("BASH_FUNC_ls%%", EnvClass::Injection),
            // Trust stores and provider routing stay refused: they are not an endpoint address.
            ("NODE_TLS_REJECT_UNAUTHORIZED", EnvClass::Injection),
            ("NODE_EXTRA_CA_CERTS", EnvClass::Injection),
            ("SSL_CERT_FILE", EnvClass::Injection),
            ("CLAUDE_CODE_USE_BEDROCK", EnvClass::Injection),
            // A loader or tool prefix with a base-URL suffix is not on the endpoint list.
            ("GIT_BASE_URL", EnvClass::Injection),
            ("PYTHON_BASE_URL", EnvClass::Injection),
            ("LD_BASE_URL", EnvClass::Injection),
            // A base URL outside the explicit endpoint list stays refused everywhere: it may be a download mirror.
            ("PUPPETEER_DOWNLOAD_BASE_URL", EnvClass::Injection),
            ("FAKE_BASE_URL", EnvClass::Injection),
            ("anthropic_bedrock_base_url", EnvClass::Injection),
            ("ANTHROPIC_API_KEY", EnvClass::Plain),
            ("PROXY_URL_FOR_TESTS", EnvClass::Plain),
            ("BASE_URL", EnvClass::Plain),
        ] {
            assert_eq!(env_name_class(name), class, "{name}");
            assert_eq!(
                is_dangerous_env_name(name),
                class != EnvClass::Plain,
                "the vault refuses both classes: {name}"
            );
        }
    }

    #[test]
    fn every_listed_endpoint_name_is_of_the_endpoint_class_in_any_case() {
        for name in super::ENDPOINT_NAMES {
            assert_eq!(env_name_class(name), EnvClass::Endpoint, "{name}");
            assert_eq!(
                env_name_class(&name.to_ascii_lowercase()),
                EnvClass::Endpoint,
                "{name}"
            );
            assert!(
                is_dangerous_env_name(name),
                "a secret still may not take {name}"
            );
        }
    }

    #[test]
    fn the_dangerous_names_are_refused_in_any_case() {
        for (name, dangerous) in [
            ("PATH", true),
            ("path", true),
            ("PathExt", true),
            ("COMSPEC", true),
            ("HOME", true),
            ("USERPROFILE", true),
            ("APPDATA", true),
            ("LOCALAPPDATA", true),
            ("TMP", true),
            ("TEMP", true),
            ("TMPDIR", true),
            ("SHELL", true),
            ("ENV", true),
            ("BASH_ENV", true),
            ("LD_PRELOAD", true),
            ("ld_library_path", true),
            ("DYLD_INSERT_LIBRARIES", true),
            ("NODE_OPTIONS", true),
            ("NODE_PATH", true),
            ("PYTHONPATH", true),
            ("PYTHONSTARTUP", true),
            ("RUBYOPT", true),
            ("PERL5OPT", true),
            ("JAVA_TOOL_OPTIONS", true),
            ("GIT_SSH_COMMAND", true),
            ("GIT_CONFIG_GLOBAL", true),
            ("GIT_EXEC_PATH", true),
            ("GIT_ASKPASS", true),
            ("SSH_AUTH_SOCK", true),
            ("ANTHROPIC_BASE_URL", true),
            ("OPENAI_BASE_URL", true),
            ("anthropic_bedrock_base_url", true),
            ("OPENAI_API_BASE", true),
            ("CLAUDE_CODE_USE_BEDROCK", true),
            ("HTTP_PROXY", true),
            ("https_proxy", true),
            ("ALL_PROXY", true),
            ("NO_PROXY", true),
            ("NODE_TLS_REJECT_UNAUTHORIZED", true),
            ("NODE_EXTRA_CA_CERTS", true),
            ("SSL_CERT_FILE", true),
            ("SSL_CERT_DIR", true),
            ("CURL_CA_BUNDLE", true),
            ("REQUESTS_CA_BUNDLE", true),
            ("OPENSSL_CONF", true),
            ("BASH_FUNC_ls%%", true),
            ("bash_func_x", true),
            ("PERL5LIB", true),
            ("RUBYLIB", true),
            ("NPM_CONFIG_REGISTRY", true),
            ("npm_config_userconfig", true),
            ("EDITOR", true),
            ("VISUAL", true),
            ("PAGER", true),
            ("SystemRoot", true),
            ("WINDIR", true),
            ("_JAVA_OPTIONS", true),
            ("CLASSPATH", true),
            ("NPM_TOKEN", false),
            ("PROXY_URL_FOR_TESTS", false),
            ("OPENAI_API_KEY", false),
            ("ANTHROPIC_API_KEY", false),
            ("GITHUB_TOKEN", false),
            ("DATABASE_URL", false),
            ("HOMEBREW_PREFIX", false),
            ("MY_PATH", false),
            ("TEMPLATE_DIR", false),
        ] {
            assert_eq!(is_dangerous_env_name(name), dangerous, "{name}");
        }
    }
}
