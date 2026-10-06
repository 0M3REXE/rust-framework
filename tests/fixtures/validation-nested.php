<?php

// Cases adapted from ValidationValidatorTest's nested required/required_if/
// required_with/confirmed tests and ValidationForEachTest's null/empty cases.
// Compare wildcard rules in Laravel Classic with typed traversal in Omega.
require __DIR__.'/../../../inspiration/laravel-skeleton/vendor/autoload.php';
$loader = new Illuminate\Translation\ArrayLoader;
$loader->addMessages('en', 'validation', require __DIR__.'/../../../inspiration/laravel-framework/src/Illuminate/Translation/lang/en/validation.php');
$factory = new Illuminate\Validation\Factory(new Illuminate\Translation\Translator($loader, 'en'));

$rules = ['members' => 'nullable|array'];
foreach (['members.*', 'members.*.children.*', 'members.*.children.*.children.*'] as $path) {
    $rules += [
        "$path.name" => 'required|string|max:2',
        "$path.mode" => 'nullable|string',
        "$path.code" => "nullable|required_if:$path.mode,admin|string",
        "$path.contact" => "nullable|required_with:$path.phone,$path.email|string",
        "$path.secret" => "nullable|prohibited_if:$path.mode,guest|string",
        "$path.password" => 'nullable|string|confirmed',
        "$path.children" => 'nullable|array',
    ];
}
$cases = [
    ['missing list', (object) []],
    ['null list', ['members' => null]],
    ['empty list', ['members' => []]],
    ['required missing child', ['members' => [(object) []]]],
    ['required null children', ['members' => [['name' => null], ['name' => null, 'other' => 'text']]]],
    ['required ignores similarly named descendants', ['members' => [['name' => 'ok', 'other' => ['name' => 'long']]]]],
    ['conditional references stay in each entry', ['mode' => 'admin', 'phone' => 'root', 'members' => [
        ['name' => 'ok', 'mode' => 'admin', 'code' => 'present'],
        ['name' => 'ok', 'mode' => 'guest'],
    ]]],
    ['conditional failures stay in each entry', ['members' => [
        ['name' => 'ok', 'mode' => 'admin'],
        ['name' => 'ok', 'mode' => 'guest', 'secret' => 'bad'],
        ['name' => 'ok', 'phone' => '123'],
    ]]],
    ['confirmation matches per entry', ['members' => [
        ['name' => 'ok', 'password' => 'one', 'password_confirmation' => 'one'],
        ['name' => 'ok', 'password' => 'two', 'password_confirmation' => 'two'],
    ]]],
    ['confirmation cannot use another entry', ['password_confirmation' => 'one', 'members' => [
        ['name' => 'ok', 'password' => 'one', 'password_confirmation' => 'two'],
        ['name' => 'ok', 'password' => 'two'],
    ]]],
    ['recursive conditions and confirmation', ['members' => [
        ['name' => 'ok', 'mode' => 'admin', 'code' => 'present', 'children' => [
            ['name' => 'ok', 'mode' => 'guest', 'secret' => 'bad', 'password' => 'one'],
            ['name' => 'ok', 'email' => 'a@example.com', 'children' => [
                ['name' => null, 'mode' => 'admin'],
            ]],
        ]],
    ]]],
    ['sparse original keys at multiple levels', ['members' => [7 => [
        'name' => 'ok', 'children' => [42 => ['name' => 'long', 'mode' => 'admin']],
    ], 2 => ['name' => 'ok', 'password' => 'secret']]]],
    ['null and empty child lists', ['members' => [
        ['name' => 'ok', 'children' => null],
        ['name' => 'ok', 'children' => []],
        ['name' => 'ok', 'children' => [(object) []]],
    ]]],
];
$fixtures = [];
foreach ($cases as [$name, $input]) {
    $validator = $factory->make(json_decode(json_encode($input), true), $rules);
    $fixtures[] = compact('name', 'input') + ['errors' => (object) $validator->errors()->messages()];
}
file_put_contents(__DIR__.'/validation-nested.json', json_encode($fixtures, JSON_PRETTY_PRINT | JSON_UNESCAPED_UNICODE | JSON_UNESCAPED_SLASHES)."\n");
