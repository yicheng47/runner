# Runner shell integration for bash. Runner starts bash with PROMPT_COMMAND
# set to source this file, so it runs once, at the first prompt, after bash
# has read the user's startup files itself. It swaps that bootstrap for the
# hook, stops exporting PROMPT_COMMAND, and reports the first directory.
__runner_osc7_status=$?

# Whether the words in $1 (hook names, prompt strings), or a function
# reachable from them, send OSC 7. Functions already found clean are listed
# in __runner_osc7_seen and are skipped. Bounded to 64 functions and 20000
# words per call.
__runner_osc7_sent_elsewhere() {
  builtin local IFS=$' \t\n$(){};|&"\'`<>=[]!' f body i=0 budget=64
  builtin local -a queue words
  [[ $1 == *']7;'* ]] && return 0
  builtin read -r -d '' -a queue <<< "$1"
  while (( i < ${#queue[@]} && i < 20000 && budget > 0 )); do
    f=${queue[i]}
    i=$((i + 1))
    [[ -z $f || $f == __runner_osc* ]] && continue
    builtin declare -F -- "$f" >/dev/null 2>&1 || continue
    [[ $__runner_osc7_seen == *" $f "* ]] && continue
    __runner_osc7_seen+="$f "
    budget=$((budget - 1))
    body=$(builtin declare -f -- "$f")
    [[ $body == *']7;'* ]] && return 0
    builtin read -r -d '' -a words <<< "$body"
    queue+=("${words[@]}")
  done
  return 1
}

# Drops hook $1 from one PROMPT_COMMAND entry $2 with the separator
# beside it, leaving the result in __runner_prompt_entry.
__runner_prompt_drop() {
  builtin local name="$1" entry="$2" nl=$'\n' pattern
  __runner_prompt_entry=$entry
  if [[ $entry == "$name" ]]; then
    __runner_prompt_entry=
    return 0
  fi
  for pattern in "${name}${nl}" "${nl}${name}" "${name}; " "; ${name}" "${name};" ";${name}"; do
    if [[ $entry == *"$pattern"* ]]; then
      __runner_prompt_entry=${entry/"$pattern"/}
      return 0
    fi
  done
  __runner_prompt_entry=${entry/"$name"/:}
}

__runner_prompt_remove() {
  builtin local name="$1" i
  if [[ "$(builtin declare -p PROMPT_COMMAND 2>/dev/null)" == "declare -a"* ]]; then
    for i in "${!PROMPT_COMMAND[@]}"; do
      __runner_prompt_drop "$name" "${PROMPT_COMMAND[i]}"
      PROMPT_COMMAND[i]=$__runner_prompt_entry
    done
  else
    __runner_prompt_drop "$name" "${PROMPT_COMMAND-}"
    PROMPT_COMMAND=$__runner_prompt_entry
  fi
  builtin unset __runner_prompt_entry
}

__runner_prompt_append() {
  builtin local name="$1" trimmed
  if [[ "$(builtin declare -p PROMPT_COMMAND 2>/dev/null)" == "declare -a"* ]]; then
    PROMPT_COMMAND+=("$name")
  elif [[ -n ${PROMPT_COMMAND-} ]]; then
    trimmed=${PROMPT_COMMAND%"${PROMPT_COMMAND##*[![:space:]]}"}
    if [[ -z $trimmed ]]; then
      PROMPT_COMMAND="$name"
    elif [[ $trimmed == *';' ]]; then
      PROMPT_COMMAND="${trimmed} ${name}"
    else
      PROMPT_COMMAND="${trimmed}; ${name}"
    fi
  else
    PROMPT_COMMAND="$name"
  fi
}

__runner_prompt_has_trailing() {
  builtin local needle="$1" found=0 i entry after
  if [[ "$(builtin declare -p PROMPT_COMMAND 2>/dev/null)" == "declare -a"* ]]; then
    for i in "${!PROMPT_COMMAND[@]}"; do
      entry=${PROMPT_COMMAND[i]}
      if (( found )); then
        after=${entry#"${entry%%[![:space:];]*}"}
        [[ -n $after ]] && return 0
      elif [[ $entry == *"$needle"* ]]; then
        found=1
        after=${entry#*"$needle"}
        after=${after#"${after%%[![:space:];]*}"}
        [[ -n $after ]] && return 0
      fi
    done
  elif [[ ${PROMPT_COMMAND-} == *"$needle"* ]]; then
    after=${PROMPT_COMMAND#*"$needle"}
    after=${after#"${after%%[![:space:];]*}"}
    [[ -n $after ]] && return 0
  fi
  return 1
}

# OSC 7 on each prompt. When the prompt hooks change, check them all again;
# when only the prompt string changes, check that. If the user's
# configuration turns out to send OSC 7 too, remove this hook.
__runner_osc7() {
  builtin local status=$? hooks="${PROMPT_COMMAND[*]-}|${precmd_functions[*]-}" roots= i
  if [[ $hooks != "${__runner_osc7_hooks-}" ]]; then
    __runner_osc7_seen=' '
    roots="$hooks ${PS1-}"
  elif [[ ${PS1-} != "${__runner_osc7_prompt-}" ]]; then
    roots=${PS1-}
  fi
  __runner_osc7_hooks=$hooks
  __runner_osc7_prompt=${PS1-}
  if [[ -n $roots ]] && __runner_osc7_sent_elsewhere "$roots"; then
    __runner_prompt_remove __runner_osc7
    return $status
  fi
  builtin local LC_ALL=C dir="$PWD"
  if [[ $dir == *[^A-Za-z0-9/._~-]* ]]; then
    builtin local c hex encoded=
    for (( i = 0; i < ${#dir}; i++ )); do
      c=${dir:i:1}
      if [[ $c == [A-Za-z0-9/._~-] ]]; then
        encoded+=$c
      else
        builtin printf -v hex '%d' "'$c"
        builtin printf -v hex '%%%02X' $(( hex & 255 ))
        encoded+=$hex
      fi
    done
    dir=$encoded
  fi
  # No host: this hook only runs in a local shell, and $HOSTNAME, read once
  # at startup, goes stale when a laptop's hostname follows the network.
  builtin printf '\033]7;file://%s\033\\' "$dir"
  return $status
}

# FinalTerm marks for the terminal's status: C from PS0 as a command
# starts, D then A once the shell is back at a prompt. They need bash 4.4's
# PS0; older bash sends none, so its status still follows its output. They
# stay when the OSC 7 hook removes itself, and put C back if PS0 is reset.
__runner_osc133() {
  builtin local status=$?
  [[ ${PS0-} == *"$__runner_osc133_start"* ]] || PS0=${PS0-}$__runner_osc133_start
  builtin printf '\033]133;D\033\\\033]133;A\033\\'
  return $status
}

# Whether the words in $1 (hook names, prompt strings, DEBUG trap), or a
# function reachable from them, send OSC 0 or OSC 2. Bounded identically to
# __runner_osc7_sent_elsewhere.
__runner_osc2_sent_elsewhere() {
  builtin local IFS=$' \t\n$(){};|&"\'`<>=[]!' f body i=0 budget=64
  builtin local -a queue words
  [[ $1 == *']0;'* || $1 == *']2;'* ]] && return 0
  builtin read -r -d '' -a queue <<< "$1"
  while (( i < ${#queue[@]} && i < 20000 && budget > 0 )); do
    f=${queue[i]}
    i=$((i + 1))
    [[ -z $f || $f == __runner_osc* ]] && continue
    builtin declare -F -- "$f" >/dev/null 2>&1 || continue
    [[ $__runner_osc2_seen == *" $f "* ]] && continue
    __runner_osc2_seen+="$f "
    budget=$((budget - 1))
    body=$(builtin declare -f -- "$f")
    [[ $body == *']0;'* || $body == *']2;'* ]] && return 0
    builtin read -r -d '' -a words <<< "$body"
    queue+=("${words[@]}")
  done
  return 1
}

__runner_osc2_finish() {
  __runner_osc2_ready=$1
  return "$2"
}

__runner_osc2_e=("")
__runner_osc2_ps1_tok='${__runner_osc2_e[(__runner_osc2_ready=1),0]}'
__runner_osc2_entry='builtin eval "$__runner_osc2_pc"'
__runner_osc2_pc='__runner_osc2_s=$?; __runner_osc2_ready=0; __runner_osc2_dbg=$(builtin trap -p DEBUG); __runner_osc2_precmd "$__runner_osc2_dbg"; if [[ -n ${__runner_osc2_trap_cmd-} ]]; then builtin eval "$__runner_osc2_trap_cmd"; __runner_osc2_trap_cmd=; fi; __runner_osc2_finish "${__runner_osc2_next_ready:-0}" "$__runner_osc2_s"'

__runner_osc2_strip_ps1_tok() {
  if [[ ${__runner_osc2_ps1_armed-} == 1 ]]; then
    if [[ ${PS1-} == "$__runner_osc2_ps1_tok"* ]]; then
      PS1=${PS1#"$__runner_osc2_ps1_tok"}
    fi
    __runner_osc2_ps1_armed=0
  fi
}

__runner_osc2_disable() {
  builtin local dbg="$1"
  __runner_osc2_ready=0
  __runner_osc2_next_ready=0
  __runner_osc2_installed=0
  __runner_osc2_trailing=0
  __runner_osc2_strip_ps1_tok
  __runner_prompt_remove "$__runner_osc2_entry"
  if [[ $dbg == *__runner_osc2_debug* ]]; then
    if [[ -n ${__runner_osc2_orig_trap-} ]]; then
      __runner_osc2_trap_cmd=$__runner_osc2_orig_trap
    else
      __runner_osc2_trap_cmd='builtin trap - DEBUG'
    fi
  fi
}

__runner_osc2_active() {
  builtin local dbg="$1" hooks prompts roots=
  hooks="${PROMPT_COMMAND[*]-}|${precmd_functions[*]-}|${preexec_functions[*]-}|${dbg}"
  prompts="${PS1-} ${PS0-}"
  if [[ $hooks != "${__runner_osc2_hooks-}" ]]; then
    __runner_osc2_seen=' '
    roots="$hooks $prompts"
  elif [[ $prompts != "${__runner_osc2_prompts-}" ]]; then
    roots=$prompts
  fi
  __runner_osc2_hooks=$hooks
  __runner_osc2_prompts=$prompts
  if [[ -n $roots ]] && __runner_osc2_sent_elsewhere "$roots"; then
    __runner_osc2_disable "$dbg"
    return 1
  fi
  return 0
}

__runner_osc2_entry_has() {
  builtin local rest="$1" cmd="$2" seg nl=$'\n'
  rest=${rest//"$nl"/;}
  while [[ -n $rest ]]; do
    if [[ $rest == *';'* ]]; then
      seg=${rest%%;*}
      rest=${rest#*;}
    else
      seg=$rest
      rest=
    fi
    seg=${seg#"${seg%%[![:space:]]*}"}
    seg=${seg%"${seg##*[![:space:]]}"}
    [[ -n $seg && $seg == "$cmd" ]] && return 0
  done
  return 1
}

__runner_osc2_in_prompt_cmd() {
  builtin local cmd="$1" entry
  for entry in ${PROMPT_COMMAND[@]+"${PROMPT_COMMAND[@]}"}; do
    __runner_osc2_entry_has "$entry" "$cmd" && return 0
  done
  return 1
}

# Ghostty-style OSC 2 title fallback: publish a concise summary of the
# top-level interactive command from the DEBUG trap and clear it on each
# prompt without clobbering BASH_REMATCH, extdebug, or user DEBUG traps.
__runner_osc2_debug() {
  builtin shopt -q extdebug && return 0
  [[ -n ${COMP_LINE-} || ${__runner_osc2_ready-} != 1 ]] && return 0
  (( ${#FUNCNAME[@]} > ${1:-1} )) && return 0
  builtin local cmd="${BASH_COMMAND-}"
  [[ -z $cmd ]] && return 0
  if [[ $cmd == __runner_osc* || $cmd == "$__runner_osc2_entry" || $cmd == 'builtin eval "${__runner_osc2_pc-}"' || $cmd == '. "$RUNNER_BASH_INTEGRATION"' ]]; then
    __runner_osc2_ready=0
    return 0
  fi
  __runner_osc2_in_prompt_cmd "$cmd" && return 0
  __runner_osc2_ready=0
  builtin local lhs val c next q esc i len sq="'" dq='"' bs='\' bt='`'
  cmd=${cmd#"${cmd%%[![:space:]]*}"}
  cmd=${cmd%%[$'\r\n']*}
  cmd=${cmd//$'\t'/ }
  cmd=${cmd//[[:cntrl:]]/}
  cmd=${cmd#"${cmd%%[![:space:]]*}"}
  while [[ $cmd == *=* ]]; do
    lhs=${cmd%%=*}
    [[ -n $lhs && $lhs == [A-Za-z_]* && $lhs != *[!A-Za-z0-9_]* ]] || break
    val=${cmd#*=}
    q=0
    esc=0
    i=0
    len=${#val}
    while (( i < len )); do
      c=${val:i:1}
      if (( esc )); then
        esc=0
      elif (( q == 1 )); then
        [[ $c == "$sq" ]] && q=0
      elif (( q == 2 )); then
        if [[ $c == "$bs" ]]; then
          esc=1
        elif [[ $c == "$dq" ]]; then
          q=0
        elif [[ $c == "$bt" ]]; then
          return 0
        elif [[ $c == '$' ]]; then
          next=${val:i+1:1}
          [[ $next == '(' || $next == '{' ]] && return 0
        fi
      else
        if [[ $c == ' ' ]]; then
          break
        elif [[ $c == "$bs" ]]; then
          esc=1
        elif [[ $c == "$sq" ]]; then
          q=1
        elif [[ $c == "$dq" ]]; then
          q=2
        elif [[ $c == "$bt" || $c == ';' || $c == '&' || $c == '|' ]]; then
          return 0
        elif [[ $c == '$' ]]; then
          next=${val:i+1:1}
          [[ $next == '(' || $next == '{' || $next == "$sq" || $next == "$dq" ]] && return 0
        fi
      fi
      i=$((i + 1))
    done
    (( q != 0 || esc != 0 )) && return 0
    if (( i >= len )); then
      cmd=
      break
    fi
    cmd=${val:i+1}
    cmd=${cmd#"${cmd%%[![:space:]]*}"}
  done
  cmd=${cmd%"${cmd##*[![:space:]]}"}
  while [[ $cmd == *'  '* ]]; do cmd=${cmd//  / }; done
  if (( ${#cmd} > 80 )); then cmd=${cmd:0:80}; fi
  [[ -n $cmd ]] && builtin printf '\033]2;%s\033\\' "$cmd"
  return 0
}

__runner_osc2_debug_chain() {
  builtin local status=$?
  __runner_osc2_debug 2
  return $status
}

__runner_osc2_precmd() {
  builtin local dbg="$1" user_body trailing=0
  __runner_osc2_next_ready=0
  __runner_osc2_strip_ps1_tok
  __runner_osc2_active "$dbg" || return 0
  if [[ ${__runner_osc2_installed-} != 1 ]]; then
    __runner_osc2_installed=1
    __runner_osc2_orig_trap=$dbg
    if [[ -n $dbg ]]; then
      user_body=${dbg#trap -- \'}
      user_body=${user_body%\' DEBUG}
      user_body=${user_body//\'\\\'\'/\'}
      __runner_osc2_chain_body=$'__runner_osc2_debug_chain\n'"$user_body"
      __runner_osc2_trap_cmd='builtin trap "$__runner_osc2_chain_body" DEBUG'
    else
      __runner_osc2_trap_cmd="builtin trap '__runner_osc2_debug' DEBUG"
    fi
  fi
  if [[ ${__runner_osc2_trailing-} == 1 ]]; then
    trailing=1
    __runner_osc2_trailing=0
  fi
  if __runner_prompt_has_trailing "$__runner_osc2_entry"; then
    __runner_prompt_remove "$__runner_osc2_entry"
    __runner_prompt_append "$__runner_osc2_entry"
    trailing=1
  fi
  builtin printf '\033]2;\033\\'
  if (( trailing )); then
    __runner_osc2_next_ready=0
    if builtin shopt -q promptvars && [[ ${PS1-} != "$__runner_osc2_ps1_tok"* ]]; then
      PS1="${__runner_osc2_ps1_tok}${PS1-}"
      __runner_osc2_ps1_armed=1
    fi
  else
    __runner_osc2_next_ready=1
  fi
  return 0
}

__runner_osc7_bootstrap='. "$RUNNER_BASH_INTEGRATION"; builtin eval "${__runner_osc2_pc-}"'
if __runner_prompt_has_trailing "$__runner_osc7_bootstrap"; then
  __runner_osc2_trailing=1
else
  __runner_osc2_trailing=0
fi
__runner_prompt_entry="__runner_osc7"
if (( BASH_VERSINFO[0] > 4 || (BASH_VERSINFO[0] == 4 && BASH_VERSINFO[1] >= 4) )); then
  __runner_osc133_start='\e]133;C\e\\'
  __runner_prompt_entry="__runner_osc133; __runner_osc7"
else
  builtin unset -f __runner_osc133
fi
if [[ "$(builtin declare -p PROMPT_COMMAND 2>/dev/null)" == "declare -a"* ]]; then
  PROMPT_COMMAND=("${PROMPT_COMMAND[@]//"$__runner_osc7_bootstrap"/$__runner_prompt_entry}")
else
  PROMPT_COMMAND=${PROMPT_COMMAND//"$__runner_osc7_bootstrap"/$__runner_prompt_entry}
fi
__runner_prompt_append "$__runner_osc2_entry"
builtin export -n PROMPT_COMMAND
builtin unset RUNNER_BASH_INTEGRATION __runner_osc7_bootstrap __runner_prompt_entry
[[ -z ${__runner_osc133_start-} ]] || __runner_osc133
__runner_osc7
builtin eval "builtin unset __runner_osc7_status; builtin return $__runner_osc7_status"
