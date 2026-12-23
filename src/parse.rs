use crate::CliArgs;

pub fn parse_cli_args() -> Result<CliArgs, Box<dyn std::error::Error>> {
    parse_cli_args_from(std::env::args().skip(1))
}

fn parse_cli_args_from(
    args: impl IntoIterator<Item = String>,
) -> Result<CliArgs, Box<dyn std::error::Error>> {
    // What：解析调用方传入的 CLI 参数序列。
    // Why：入口只支持 profile + 单个命令，先用最小解析避免把 CLI 合同扩成第二套配置系统。
    let mut command = None;
    let mut profile = None;
    let mut create_profile = None;
    let mut target = None;
    let mut embedding_dimension = None;
    let mut embedding_rpm = None;
    let mut embedding_tpm = None;
    let mut args_json = None;
    let mut auth_token = None;
    let mut args = args.into_iter();

    while let Some(arg) = args.next() {
        match arg.as_str() {
            "server" | "daemon" | "init" | "prepare-embedding-next" => {
                if command.is_some() {
                    return Err(format!("顶层命令不能重复: {arg}").into());
                }
                command = Some(arg);
            }
            "--profile" => profile = Some(args.next().ok_or("--profile 缺少 profile 名称")?),
            "--rpm" | "--tpm" => {
                let slot = if arg == "--rpm" { &mut embedding_rpm } else { &mut embedding_tpm };
                if slot.is_some() {
                    return Err(format!("{arg} 不能重复使用").into());
                }
                let value = args.next().ok_or_else(|| format!("{arg} 缺少限速值"))?;
                let limit = value.parse::<u32>().ok().filter(|value| *value > 0)
                    .ok_or_else(|| format!("{arg} 必须为正整数"))?;
                *slot = Some(limit);
            }
            "--dimension" => {
                if embedding_dimension.is_some() {
                    return Err("--dimension 不能重复使用".into());
                }
                let value = args.next().ok_or("--dimension 缺少目标维度")?;
                let dimension = value.parse::<usize>().map_err(|_| "--dimension 必须为整数")?;
                if !(1..=2000).contains(&dimension) {
                    return Err("--dimension 必须在 1..=2000 范围内".into());
                }
                embedding_dimension = Some(dimension);
            }
            "--create_profile" => {
                if create_profile.is_some() {
                    return Err("--create_profile 不能重复使用".into());
                }
                let name = args.next().ok_or("--create_profile 缺少 profile 名称")?;
                validate_profile_name(name.as_str())?;
                create_profile = Some(name);
            }
            "--target" => {
                if target.is_some() {
                    return Err("--target 不能重复使用".into());
                }
                target = Some(args.next().ok_or("--target 缺少目标数据库名称")?);
            }
            "--args" => {
                if args_json.is_some() {
                    return Err("--args 不能重复使用".into());
                }
                args_json = Some(args.next().ok_or("--args 缺少 JSON object")?);
            }
            "--auth" => auth_token = Some(args.next().ok_or("--auth 缺少 auth_token")?),
            _ => return Err(format!("未知参数: {arg}").into()),
        }
    }

    let preparing = command.as_deref() == Some("prepare-embedding-next");
    if (embedding_rpm.is_some() || embedding_tpm.is_some()) && !preparing {
        return Err("--rpm/--tpm 只能和 prepare-embedding-next 一起使用".into());
    }
    if preparing && (embedding_rpm.is_none() || embedding_tpm.is_none()) {
        return Err("请同时提供 --rpm 和 --tpm，例如 --rpm 50 --tpm 500000".into());
    }
    if embedding_dimension.is_some() && command.as_deref() != Some("prepare-embedding-next") {
        return Err("--dimension 只能和 prepare-embedding-next 一起使用".into());
    }
    if let Some(command) = command.as_deref().filter(|_| args_json.is_some()) {
        return Err(format!("{command} 不支持 --args").into());
    }
    if create_profile.is_some() {
        if profile.is_some() {
            return Err("--create_profile 不支持 --profile".into());
        }
        if let Some(command) = command.as_deref() {
            return Err(format!("--create_profile 不能和 {command} 同时使用").into());
        }
        if args_json.is_some() {
            return Err("--create_profile 不支持 --args".into());
        }
        if auth_token.is_some() {
            return Err("--create_profile 不支持 --auth".into());
        }
    } else if target
        .as_deref()
        .is_some_and(|value| !value.trim().is_empty())
    {
        return Err("--target 只能和 --create_profile 一起使用".into());
    }
    if auth_token.is_some() {
        if let Some(command) = command.as_deref() {
            return Err(format!("--auth 不能和 {command} 同时使用").into());
        }
        if args_json.is_some() {
            return Err("--auth 不支持 --args".into());
        }
    }

    if preparing && embedding_dimension.is_none() {
        return Err("请通过 --dimension <1..=2000> 输入目标维度，例如 --dimension 1024".into());
    }

    Ok(CliArgs {
        command,
        profile,
        create_profile,
        target: target.and_then(|value| {
            let value = value.trim();
            (!value.is_empty()).then(|| value.to_string())
        }),
        args_json,
        embedding_dimension,
        embedding_rpm,
        embedding_tpm,
        auth_token,
    })
}

fn validate_profile_name(name: &str) -> Result<(), Box<dyn std::error::Error>> {
    let valid = name.as_bytes().first().is_some_and(u8::is_ascii_lowercase)
        && name
            .bytes()
            .all(|byte| byte.is_ascii_lowercase() || byte.is_ascii_digit() || byte == b'_');
    if !valid {
        return Err("profile 名称必须匹配 [a-z][a-z0-9_]*".into());
    }
    if name.len() > crate::PROFILE_NAME_MAX_LEN {
        return Err(format!("profile 名称长度不能超过 {}", crate::PROFILE_NAME_MAX_LEN).into());
    }
    if matches!(name, "postgres" | "template0" | "template1") {
        return Err("profile 名称是保留名".into());
    }
    Ok(())
}

pub fn parse_args_json(args_json: &str) -> Result<serde_json::Value, Box<dyn std::error::Error>> {
    // Why：先把 CLI 输入收敛成一个 JSON object，后面的工具分发才不会接收多种入口形状。
    let request_args = serde_json::from_str::<serde_json::Value>(args_json)?;

    if !request_args.is_object() {
        return Err("--args 必须是 JSON object".into());
    }

    Ok(request_args)
}

#[cfg(test)]
mod tests {
    use super::parse_cli_args_from;

    #[test]
    fn parse_cli_args_accepts_target_database_for_create_profile() {
        let cli_args = parse_cli_args_from(vec![
            "--create_profile".to_string(),
            "maccodex".to_string(),
            "--target".to_string(),
            "mem_codex".to_string(),
        ])
        .unwrap();

        assert_eq!(cli_args.target.as_deref(), Some("mem_codex"));
    }

    #[test]
    fn parse_cli_args_rejects_nonempty_target_without_create_profile() {
        let error = match parse_cli_args_from(vec!["--target".to_string(), "mem_codex".to_string()])
        {
            Ok(_) => panic!("target should require create_profile"),
            Err(error) => error,
        };

        assert_eq!(
            error.to_string(),
            "--target 只能和 --create_profile 一起使用"
        );
    }

    #[test]
    fn parse_cli_args_rejects_invalid_create_profile_names() {
        for name in [
            "Riko",
            "riKo",
            "1riko",
            "riko-codex",
            "abcdefghijklmnopqrstuvwxyzabcde",
            "postgres",
            "template0",
        ] {
            let error =
                match parse_cli_args_from(vec!["--create_profile".to_string(), name.to_string()]) {
                    Ok(_) => panic!("invalid profile name should be rejected: {name}"),
                    Err(error) => error,
                };

            assert!(error.to_string().starts_with("profile 名称"));
        }
    }

    #[test]
    fn parse_cli_args_rejects_create_profile_with_other_entrypoints() {
        for extra in ["server", "init", "--profile", "--args", "--auth"] {
            let mut args = vec![
                "--create_profile".to_string(),
                "rikocodex".to_string(),
                extra.to_string(),
            ];
            if matches!(extra, "--profile" | "--args" | "--auth") {
                args.push("value".to_string());
            }

            let error = match parse_cli_args_from(args) {
                Ok(_) => panic!("--create_profile should reject {extra}"),
                Err(error) => error,
            };

            assert!(error.to_string().contains("--create_profile"));
        }
    }

    #[test]
    fn parse_cli_args_rejects_missing_option_values() {
        for (option, expected) in [
            ("--profile", "--profile 缺少 profile 名称"),
            ("--target", "--target 缺少目标数据库名称"),
            ("--args", "--args 缺少 JSON object"),
            ("--auth", "--auth 缺少 auth_token"),
        ] {
            let error = match parse_cli_args_from(vec![option.to_string()]) {
                Ok(_) => panic!("{option} should reject missing value"),
                Err(error) => error,
            };

            assert_eq!(error.to_string(), expected);
        }
    }

    #[test]
    fn parse_cli_args_rejects_unknown_command() {
        let error = match parse_cli_args_from(vec!["migrate".to_string()]) {
            Ok(_) => panic!("unknown command should be rejected"),
            Err(error) => error,
        };

        assert_eq!(error.to_string(), "未知参数: migrate");
    }

    #[test]
    fn parse_cli_args_rejects_auth_with_other_entrypoints() {
        let cases = [
            vec![
                "--profile".to_string(),
                "maccodex".to_string(),
                "--auth".to_string(),
                "token".to_string(),
                "--args".to_string(),
                "{}".to_string(),
            ],
            vec![
                "--profile".to_string(),
                "maccodex".to_string(),
                "init".to_string(),
                "--auth".to_string(),
                "token".to_string(),
            ],
            vec![
                "server".to_string(),
                "--auth".to_string(),
                "token".to_string(),
            ],
        ];

        for args in cases {
            let error = match parse_cli_args_from(args) {
                Ok(_) => panic!("--auth should reject mixed entrypoints"),
                Err(error) => error,
            };

            assert!(error.to_string().contains("--auth"));
        }
    }
}
