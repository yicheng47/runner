# Runner shell integration for zsh. Runner points ZDOTDIR here for the one
# file zsh reads first, so put the user's ZDOTDIR back before anything else:
# the rest of their startup files then load from where they always do.
if [[ -n "${RUNNER_ZSH_ZDOTDIR+X}" ]]; then
  builtin export ZDOTDIR="$RUNNER_ZSH_ZDOTDIR"
  builtin unset RUNNER_ZSH_ZDOTDIR
else
  builtin unset ZDOTDIR
fi

{
  builtin typeset _runner_file="${ZDOTDIR-$HOME}/.zshenv"
  [[ ! -r "$_runner_file" ]] || builtin source -- "$_runner_file"
} always {
  if [[ -o interactive ]]; then
    # Whether the words in $1 (hook names, prompt strings), or a function
    # reachable from them, send OSC 7. Functions already found clean are in
    # __runner_osc7_seen and are skipped. Bounded to 256 functions and
    # 512 KiB of source per call.
    __runner_osc7_sent_elsewhere() {
      builtin emulate -L zsh
      builtin local -a names queue next
      builtin local f body budget=256 bytes=524288
      builtin local IFS=$' \t\n$(){};|&"\'`<>=[]!'
      [[ $1 == *']7;'* ]] && return 0
      names=(${(k)functions})
      queue=(${=1})
      while (( $#queue && budget > 0 && bytes > 0 )); do
        next=()
        for f in ${(u)${queue:*names}}; do
          [[ $f == __runner_osc* || -n ${__runner_osc7_seen[$f]-} ]] && continue
          __runner_osc7_seen[$f]=1
          body=${functions[$f]-}
          if [[ $body == 'builtin autoload -X'* ]]; then
            builtin autoload +X -- $f 2>/dev/null
            body=${functions[$f]-}
          fi
          [[ $body == *']7;'* ]] && return 0
          (( budget -= 1, bytes -= $#body ))
          next+=(${=body})
        done
        queue=($next)
      done
      return 1
    }
    # OSC 7 on each prompt. When the prompt hooks change, check them all
    # again; when only the prompt strings change, check those. If the user's
    # configuration turns out to send OSC 7 too, remove this hook.
    __runner_osc7() {
      builtin emulate -L zsh
      builtin setopt no_multibyte
      builtin local hooks="${(j: :)precmd_functions}|${(j: :)chpwd_functions}"
      builtin local prompts="${PS1-} ${RPS1-}" roots=
      if [[ $hooks != "${__runner_osc7_hooks-}" ]]; then
        typeset -gA __runner_osc7_seen=()
        roots="precmd chpwd $hooks $prompts"
      elif [[ $prompts != "${__runner_osc7_prompts-}" ]]; then
        roots=$prompts
      fi
      typeset -g __runner_osc7_hooks=$hooks __runner_osc7_prompts=$prompts
      if [[ -n $roots ]] && __runner_osc7_sent_elsewhere "$roots"; then
        precmd_functions=(${precmd_functions:#__runner_osc7})
        return 0
      fi
      builtin local dir="$PWD"
      if [[ $dir == *[^A-Za-z0-9/._~-]* ]]; then
        builtin local c hex encoded=
        for c in ${(s::)dir}; do
          if [[ $c == [A-Za-z0-9/._~-] ]]; then
            encoded+=$c
          else
            builtin printf -v hex '%%%02X' "'$c"
            encoded+=$hex
          fi
        done
        dir=$encoded
      fi
      # No host: this hook only runs in a local shell, and $HOST, read once at
      # startup, goes stale when a laptop's hostname follows the network.
      builtin printf '\e]7;file://%s\e\\' "$dir"
    }
    (( ${precmd_functions[(Ie)__runner_osc7]} )) || precmd_functions+=(__runner_osc7)
    # FinalTerm marks for the terminal's status: C as a command starts, D
    # then A once the shell is back at a prompt. They stay when the OSC 7
    # hook removes itself.
    __runner_osc133_preexec() { builtin printf '\e]133;C\e\\' }
    __runner_osc133_precmd() { builtin printf '\e]133;D\e\\\e]133;A\e\\' }
    (( ${preexec_functions[(Ie)__runner_osc133_preexec]} )) || preexec_functions+=(__runner_osc133_preexec)
    (( ${precmd_functions[(Ie)__runner_osc133_precmd]} )) || precmd_functions+=(__runner_osc133_precmd)
    # Whether the words in $1 (hook names, prompt strings), or a function
    # reachable from them, send OSC 0 or OSC 2. Bounded identically to
    # __runner_osc7_sent_elsewhere so Runner backs off if user config manages
    # terminal titles.
    __runner_osc2_sent_elsewhere() {
      builtin emulate -L zsh
      builtin local -a names queue next
      builtin local f body budget=256 bytes=524288
      builtin local IFS=$' \t\n$(){};|&"\'`<>=[]!'
      [[ $1 == *']0;'* || $1 == *']2;'* ]] && return 0
      names=(${(k)functions})
      queue=(${=1})
      while (( $#queue && budget > 0 && bytes > 0 )); do
        next=()
        for f in ${(u)${queue:*names}}; do
          [[ $f == __runner_osc* || -n ${__runner_osc2_seen[$f]-} ]] && continue
          __runner_osc2_seen[$f]=1
          body=${functions[$f]-}
          if [[ $body == 'builtin autoload -X'* ]]; then
            builtin autoload +X -- $f 2>/dev/null
            body=${functions[$f]-}
          fi
          [[ $body == *']0;'* || $body == *']2;'* ]] && return 0
          (( budget -= 1, bytes -= $#body ))
          next+=(${=body})
        done
        queue=($next)
      done
      return 1
    }
    __runner_osc2_active() {
      builtin emulate -L zsh
      builtin local hooks="${(j: :)precmd_functions}|${(j: :)preexec_functions}|${(j: :)chpwd_functions}"
      builtin local prompts="${PS1-} ${RPS1-}" roots=
      if [[ $hooks != "${__runner_osc2_hooks-}" ]]; then
        typeset -gA __runner_osc2_seen=()
        roots="precmd preexec chpwd $hooks $prompts"
      elif [[ $prompts != "${__runner_osc2_prompts-}" ]]; then
        roots=$prompts
      fi
      typeset -g __runner_osc2_hooks=$hooks __runner_osc2_prompts=$prompts
      if [[ -n $roots ]] && __runner_osc2_sent_elsewhere "$roots"; then
        precmd_functions=(${precmd_functions:#__runner_osc2_precmd})
        preexec_functions=(${preexec_functions:#__runner_osc2_preexec})
        return 1
      fi
      return 0
    }
    # Ghostty-style OSC 2 title fallback: publish a concise summary of the
    # running command on preexec and clear it on precmd so idle shells fall
    # back to the shell name while foreground programs can still set OSC 0/2.
    __runner_osc2_preexec() {
      builtin emulate -L zsh
      __runner_osc2_active || return 0
      builtin local cmd=$1 lhs val c next q esc i len
      cmd=${cmd#${cmd%%[^[:space:]]*}}
      cmd=${cmd%%[$'\r\n']*}
      cmd=${cmd//$'\t'/ }
      cmd=${cmd//[[:cntrl:]]/}
      cmd=${cmd#${cmd%%[^[:space:]]*}}
      while [[ $cmd == *=* ]]; do
        lhs=${cmd%%=*}
        [[ -n $lhs && $lhs == [A-Za-z_]* && $lhs != *[^A-Za-z0-9_]* ]] || break
        val=${cmd#*=}
        q=0
        esc=0
        i=1
        len=$#val
        while (( i <= len )); do
          c=${val[i]}
          if (( esc )); then
            esc=0
          elif (( q == 1 )); then
            [[ $c == \' ]] && q=0
          elif (( q == 2 )); then
            if [[ $c == \\ ]]; then
              esc=1
            elif [[ $c == \" ]]; then
              q=0
            elif [[ $c == '`' ]]; then
              return 0
            elif [[ $c == '$' ]]; then
              next=${val[i+1]-}
              [[ $next == '(' || $next == '{' ]] && return 0
            fi
          else
            if [[ $c == ' ' ]]; then
              break
            elif [[ $c == \\ ]]; then
              esc=1
            elif [[ $c == \' ]]; then
              q=1
            elif [[ $c == \" ]]; then
              q=2
            elif [[ $c == '`' || $c == ';' || $c == '&' || $c == '|' ]]; then
              return 0
            elif [[ $c == '$' ]]; then
              next=${val[i+1]-}
              [[ $next == '(' || $next == '{' || $next == \' || $next == \" ]] && return 0
            fi
          fi
          (( i += 1 ))
        done
        (( q != 0 || esc != 0 )) && return 0
        if (( i > len )); then
          cmd=
          break
        fi
        cmd=${val[i+1,-1]}
        cmd=${cmd#${cmd%%[^[:space:]]*}}
      done
      cmd=${cmd%${cmd##*[^[:space:]]}}
      while [[ $cmd == *'  '* ]]; do cmd=${cmd//  / }; done
      (( $#cmd > 80 )) && cmd=${cmd[1,80]}
      [[ -n $cmd ]] && builtin printf '\e]2;%s\e\\' "$cmd"
    }
    __runner_osc2_precmd() {
      builtin emulate -L zsh
      __runner_osc2_active || return 0
      builtin printf '\e]2;\e\\'
    }
    (( ${preexec_functions[(Ie)__runner_osc2_preexec]} )) || preexec_functions+=(__runner_osc2_preexec)
    (( ${precmd_functions[(Ie)__runner_osc2_precmd]} )) || precmd_functions+=(__runner_osc2_precmd)
  fi
  builtin unset _runner_file
}
