# devbox-hold-state VALUE NOW: what the VM's devbox-hold-until tag means
# at NOW (epoch seconds). Prints one line:
#   forever          held until someone releases it
#   until <epoch>    held until then
#   expired <epoch>  was held until then; no hold now
#   none             no tag
#   malformed        anything else; counts as no hold
# The idle check (idle-stop.nix) packages this; the CLI's hold.py reads
# the tag the same way. Tested by infra/devboxes/cli/tests/test_idle_hold.py.

value=${1-}
now=${2:?usage: devbox-hold-state VALUE NOW}

# Trim surrounding whitespace.
value=${value#"${value%%[![:space:]]*}"}
value=${value%"${value##*[![:space:]]}"}

case $value in
  "")
    echo none
    ;;
  forever)
    echo forever
    ;;
  *[!0-9]*)
    echo malformed
    ;;
  *)
    # Up to 12 digits keeps the arithmetic far from overflow.
    if [ "${#value}" -gt 12 ]; then
      echo malformed
    elif [ "$((10#$value))" -gt "$now" ]; then
      echo "until $((10#$value))"
    else
      echo "expired $((10#$value))"
    fi
    ;;
esac
